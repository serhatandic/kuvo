use super::*;
use crate::queue::{github::Seen, mentions::Index};
use kuvo_protocol::routes::patch_kuvo_work_queue_items_item as patch;

pub(super) fn can_prepare(fields: &Value, staged: &Staged) -> bool {
    staged.is_empty() && ["before", "after", "remove", "assignee", "labels", "_kuvoLifecycle"]
        .iter().all(|key| fields.get(*key).is_none())
}

impl Writer {
    pub(super) fn register_edits(&self, registry: &mut Registry) {
        let writer = self.clone();
        registry.register::<patch::Spec, _, _>(Access::Any, move |call| {
            let writer = writer.clone();
            let reference = super::super::routes::decode(call.param("item"));
            async move {
                if !work_queue_client(&call.request.caller) {
                    return Err(Refusal::new(StatusCode::FORBIDDEN, CLIENT));
                }
                let fields: Value =
                    serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
                super::notes::validate(&fields)?;
                if store::item_id(&reference) && fields.get("baseRevision").is_some() {
                    return offline::reply(
                        writer
                            .ordinary_edit(
                                &call.request.caller,
                                &call.request.headers,
                                &reference,
                                fields,
                                false,
                                false,
                            )
                            .await?,
                    );
                }
                if let Some(answer) = writer.app_to_main(&call.request, Some(&reference)).await? {
                    return typed(answer);
                }
                writer.summary_refusal(&reference).await?;
                let local = local_work_queue_app(&call.request.caller);
                let answer = writer.edit(reference, fields, local, call.extension::<RouteWrite>().cloned()).await?;
                writer.copies.confirm().await;
                typed(answer)
            }
        });
    }

    pub(super) async fn edit(
        &self,
        reference: String,
        fields: Value,
        local: bool,
        write: Option<RouteWrite>,
    ) -> Result<Value, Refusal> {
        let (fields, staged) =
            if fields.get("itemRelation").is_some() || fields.get("files").is_none() {
                (fields, Staged::default())
            } else {
                let writer = self.clone();
                tokio::task::spawn_blocking(move || {
                    let staged = writer
                        .files
                        .stage(&writer.store, fields.get("files"), local)?;
                    Ok::<_, Refusal>((fields, staged))
                })
                .await
                .map_err(internal)??
            };
        let people = self.assignees().await?;
        let prepare = fields.get("itemRelation").is_some() || can_prepare(&fields, &staged);
        let writer = self.clone();
        tokio::task::spawn_blocking(move || writer.edit_existing(prepare, |all, changes| {
            let now = kuvo_store::now_ms();
            let reference = writer
                .refs
                .parse(&reference)
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no such item."))?;
            let item = writer
                .refs
                .find(all, &reference)
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no item like that."))?;
            writer.admit(&item.owner)?;
            let answer = if RouteWrite::replay(write.as_ref(), &writer.store, item)? {
                view::mutation(item, &people)
            } else if let Some(relation) = fields.get("itemRelation") {
                let other = relation["item"].as_str()
                    .ok_or_else(|| bad("Choose two items that are still in the Work Queue."))?;
                let kind = match relation.get("kind") {
                    Some(Value::Null) => None,
                    Some(Value::String(name)) => Some(tools::relation_kind(name)
                        .ok_or_else(|| bad("Choose a kind of link and try again."))?),
                    _ => return Err(bad("Choose a kind of link and try again.")),
                };
                let changes = changes.expect("links are prepared");
                Relations::new(all, item).set(changes, other, kind, now, &json!({"user":true}))?;
                if let Some(write) = &write {
                    write.record(changes.row(item))?;
                }
                let mut answer = view::mutation(item, &people);
                answer["itemRelationApplied"] = true.into();
                answer
            } else {
                if item.removed.is_some() {
                    return Err(bad("It's deleted: bring it back first."));
                }
                // (Saved over what the writer last saw, or not at all.)
                if fields.get("ifUpdated").is_some_and(|seen| seen.as_f64() != Some(item.updated.at)) {
                    return Err(Refusal::json(StatusCode::CONFLICT, json!({"message":"It was changed meanwhile.","reason":"changed-meanwhile"})));
                }
                writer.edit_row(
                    item,
                    &fields,
                    &staged,
                    ChangeContext {
                        all,
                        people: &people,
                        now,
                        who: &json!({"user":true}),
                    },
                    Value::Object((*item.saved).clone()),
                    changes,
                    |row| {
                        if let Some(write) = &write {
                            write.record(row)?;
                        }
                        writer.observe_known(row, &item.id);
                        Ok(())
                    },
                )?
            };
            Ok(answer)
        }))
        .await
        .map_err(internal)?
    }

    pub(super) fn edit_fields(
        &self,
        item: &Item,
        fields: &Value,
        staged: &Staged,
        context: ChangeContext<'_>,
        revise: impl FnOnce(&mut Value) -> Result<(), Refusal>,
    ) -> Result<Value, Refusal> {
        self.edit_row(
            item,
            fields,
            staged,
            context,
            Value::Object((*item.saved).clone()),
            None,
            revise,
        )
    }

    pub(super) fn edit_row(
        &self,
        item: &Item,
        fields: &Value,
        staged: &Staged,
        context: ChangeContext<'_>,
        mut row: Value,
        changes: Option<&mut replace::Changes>,
        revise: impl FnOnce(&mut Value) -> Result<(), Refusal>,
    ) -> Result<Value, Refusal> {
        let ChangeContext {
            all,
            people,
            now,
            who,
        } = context;
        super::notes::change(&mut row, fields, who, now)?;
        let mut documents = std::collections::BTreeMap::<String, Document>::new();
        let previous = item.status.as_str();
        let new_status = fields
            .get("status")
            .map(status_of)
            .transpose()?
            .unwrap_or(previous);
        let status_changed = previous != new_status;
        let to_top = fields["top"].as_bool() == Some(true);
        let stamp = json!({"at":now,"by":who});
        if row.get("source").is_some() {
            let mut projection = row.clone();
            Seen::read(&self.store)
                .map_err(storage_refusal)?
                .apply(&self.refs, &mut projection);
            let name = tools::item_name(&projection);
            if fields.get("title").is_some()
                || fields.get("body").is_some()
                || fields.get("removeInlineImages").is_some()
            {
                return Err(bad(format!(
                    "{name} takes its title and description from GitHub: change them there."
                )));
            }
            if !staged.is_empty() && who["user"] == true {
                return Err(bad(format!(
                    "{name} takes its description from GitHub: attach files there."
                )));
            }
            if projection.get("keptIn").is_some()
                && !super::notes::changing(fields)
                && (who["user"] == true || fields.get("status").is_some())
            {
                return Err(bad(if projection["seen"]["gone"] == true {
                    format!(
                        "{name} is gone from GitHub (or gh here can no longer see it), so it's Done: it's back where it stood once GitHub shows it again."
                    )
                } else {
                    format!(
                        "{name} is closed on GitHub, so it's Done: it's back where it stood once it's reopened there."
                    )
                }));
            }
            if fields.get("status").is_some() && status::closed(new_status) {
                return Err(bad(format!(
                    "{name} is Done or Canceled once it's closed on GitHub (or, a pull request, merged): close it there, or let the pull request that fixes it close it."
                )));
            }
        }
        if let Some(value) = fields.get("title") {
            let title = limit(&plain_name(&text(value, 800, "The title")?), 200);
            if title.is_empty() {
                return Err(bad("A title can't be empty."));
            }
            row["title"] = title.into();
        }
        if let Some(value) = fields.get("body") {
            row["body"] = text(value, 100_000, "The description (body)")?.into();
        }
        if let Some(removals) = fields.get("removeInlineImages") {
            let urls = pictures_to_remove(item, removals)?;
            let body = row["body"].as_str().unwrap_or_default().to_owned();
            row["body"] = self.refs.mentions.without_pictures(body, &urls).into();
        }
        if fields.get("status").is_some() {
            let fields_kept = row.as_object_mut().expect("queue item");
            fields_kept.remove("needsYouAutomatically");
            // An explicit decision takes precedence over a start's automatic move.
            // Automatic asks do not replace it, and a lifecycle return to the earlier status keeps it.
            if fields.get("_kuvoLifecycle").is_none() {
                fields_kept.remove("automaticProgress");
            }
        }
        if status_changed {
            row["status"] = new_status.into();
            if status::closed(new_status) {
                row["doneAt"] = now.into();
                row["sessions"] = json!([]);
            } else {
                row.as_object_mut().expect("queue item").remove("doneAt");
            }
        }
        if let Some(value) = fields.get("priority") {
            change_or_remove(&mut row, "priority", priority_of(value)?.map(Value::from));
        }
        if let Some(value) = fields.get("due") {
            change_or_remove(&mut row, "due", due_of(value)?.map(Value::from));
        }
        if let Some(value) = fields.get("labels") {
            let setup = self.setup.queue_setup();
            let book = labels::shown(&self.store, setup.as_ref()).map_err(storage_refusal)?;
            row["labels"] = json!(labels_of(value, &book)?);
        }
        if fields.get("assignee").is_some() {
            let target = assignee(fields, people)?;
            change_or_remove(&mut row, "assignee", target);
        }

        // Giving personal work to a local bot places it in that bot's queue.
        let destination = (item.owner == "usr_you"
            && who["user"] == true
            && fields.get("assignee").is_some()
            && row["assignee"]["kind"] == "bot")
            .then(|| row["assignee"]["id"].as_str())
            .flatten()
            .and_then(|id| people.bot_session(id))
            .unwrap_or(&item.owner);
        if destination != item.owner {
            self.admit(destination)?;
            if all
                .iter()
                .filter(|item| {
                    item.owner == destination
                        && item.removed.is_none()
                        && !status::closed(&item.status)
                })
                .count()
                >= 2000
            {
                return Err(bad("That queue has 2000 open items already."));
            }
            self.document(&mut documents, destination, now)?;
        }

        // Allocate an order between neighbors, renumbering a dense status first.
        let same_status = |other: &&Arc<Item>| {
            other.id != item.id && other.removed.is_none() && other.status == new_status
        };
        let ordering = status_changed || to_top || fields.get("before").is_some() || fields.get("after").is_some();
        let ordered = if ordering { all } else { &[] };
        let old_index = ordered
            .iter()
            .filter(|other| {
                other.id != item.id
                    && other.status == previous
                    && other.removed.is_none()
                    && other.order < item.order
            })
            .count();
        let mut peers: Vec<_> = ordered
            .iter()
            .filter(same_status)
            .map(|other| (other.as_ref(), other.order))
            .collect();
        peers.sort_by(|a, b| a.1.total_cmp(&b.1));
        let before = fields.get("before");
        let after = fields.get("after");
        let order = if let Some(named) = before.or(after) {
            let named = match named {
                Value::String(text) => text.clone(),
                Value::Number(value)
                    if value
                        .as_u64()
                        .is_some_and(|value| (1..1_000_000).contains(&value)) =>
                {
                    value.to_string()
                }
                _ => return Err(bad("There's no item like that to put it beside.")),
            };
            let reference = self
                .refs
                .parse(&named)
                .ok_or_else(|| bad("There's no item like that to put it beside."))?;
            let beside = self
                .refs
                .named(all, &reference)
                .filter(|beside| beside.id != item.id && beside.removed.is_none())
                .min_by_key(|beside| beside.status != new_status)
                .ok_or_else(|| bad(format!("There's no other item {named} to put it beside.")))?;
            if beside.status != new_status {
                let display = item_name(beside);
                let status_name = |id: &str| {
                    STATUSES
                        .iter()
                        .find(|status| status.id == id)
                        .map(|status| status.name.to_owned())
                        .unwrap_or_else(|| id.to_owned())
                };
                return Err(bad(format!(
                    "{display} is {}, not {}: give it that status first (status).",
                    status_name(&beside.status),
                    status_name(new_status)
                )));
            }
            let is_after = before.is_none();
            let anchor = peers
                .iter()
                .position(|(other, _)| other.id == beside.id)
                .expect("same status peer");
            let neighbor = |entries: &[(&Item, f64)]| {
                let current = entries[anchor].1;
                if is_after {
                    entries
                        .iter()
                        .find(|(_, order)| *order > current)
                        .map(|(_, order)| *order)
                } else {
                    entries
                        .iter()
                        .rev()
                        .find(|(_, order)| *order < current)
                        .map(|(_, order)| *order)
                }
            };
            if neighbor(&peers).is_some_and(|order| (order - peers[anchor].1).abs() < 1e-6) {
                let moving = if status_changed {
                    place(all, Some(&item.id), new_status, to_top)
                } else {
                    item.order
                };
                let before_moving = peers
                    .iter()
                    .filter(|(other, order)| {
                        *order < moving
                            || (*order == moving
                                && all.iter().position(|candidate| candidate.id == other.id)
                                    < all.iter().position(|candidate| candidate.id == item.id))
                    })
                    .count();
                for (index, (other, order)) in peers.iter_mut().enumerate() {
                    *order = (index + usize::from(index >= before_moving)) as f64;
                    let document = self.document(&mut documents, &other.owner, now)?;
                    let kept = document
                        .items
                        .find_mut(|row| row["id"] == other.id)
                        .expect("reordered row");
                    kept["order"] = json!(*order);
                }
            }
            let base = peers[anchor].1;
            neighbor(&peers).map_or_else(
                || if is_after { base + 1.0 } else { base - 1.0 },
                |next| (base + next) / 2.0,
            )
        } else if status_changed || (fields.get("status").is_none() && to_top) {
            place(all, Some(&item.id), new_status, to_top)
        } else {
            item.order
        };
        row["order"] = json!(order);
        let new_index = peers.iter().filter(|(_, before)| *before < order).count();
        if status_changed && new_status == "done" {
            append_event(&mut row, json!({"at":now,"by":who,"kind":"done"}));
        } else if status_changed || new_index != old_index {
            let mut moved =
                json!({"at":now,"by":who,"kind":"moved","from":previous,"to":new_status});
            if new_index == 0 && (to_top || before.is_some() || after.is_some()) {
                moved["top"] = true.into();
            }
            append_event(&mut row, moved);
        }
        row["updated"] = stamp;
        if destination != item.owner {
            let now = now.max((item.updated.at + 1.0) as i64);
            row["owner"] = destination.into();
            row["updated"] = json!({"at":now,"by":who});
            moving::note_hand(&mut row, &item.owner, destination, who, now);
            if !status::closed(new_status) {
                self.link_session(&mut row, destination, now);
            }
        }
        let removed = take_files(
            &mut row,
            fields.get("remove").filter(|_| who["user"] != true),
        );
        let comment = fields.get("comment").map(|said| comment_of(said, item)).transpose()?;
        let published = if let Some((text, reply)) = comment {
            // A comment's pictures are the item's files, named in the comment as a description names them.
            let body = std::mem::replace(&mut row["body"], text.into());
            let published = self.files.publish(&self.store, &mut row, staged, true, now)?;
            let text = std::mem::replace(&mut row["body"], body);
            let mut note = json!({"at":now,"by":who,"text":text});
            if let Some(reply) = reply {
                note["replyTo"] = reply.into();
            }
            super::append_note(&mut row, note);
            published
        } else {
            self.files.publish(&self.store, &mut row, staged, fields.get("body").is_some(), now)?
        };
        if who["user"] == true {
            let before = Value::Object((*item.saved).clone());
            if let Some(event) = super::edited_event(&before, &row, &["title", "body", "priority", "labels", "assignee", "due"], now, who) {
                append_event(&mut row, event);
            }
        }
        revise(&mut row)?;
        let parsed = Item::read(destination, &row).expect("changed queue item");
        let before = Index::read(item);
        if parsed.body != item.body || parsed.notes != item.notes || before.is_none() {
            let index = Index::rebuild(&self.refs.mentions, &parsed, all, before.as_ref());
            row["mentionIndex"] = json!(index);
            row.as_object_mut()
                .expect("queue item")
                .remove("mentionLinks");
        }
        let parsed = Item::read(destination, &row).expect("changed queue item");
        let mut answer = view::mutation(&parsed, people);
        if fields.get("removeInlineImages").is_some() {
            answer["inlineImagesApplied"] = true.into();
        }
        if let Some(changes) = changes {
            assert!(destination == item.owner && documents.is_empty() && removed.is_empty() && staged.is_empty());
            changes.replace(item, row);
            return Ok(answer);
        }
        if destination == item.owner && documents.is_empty() {
            published.commit();
            self.replace_item(item, parsed, now)?;
        } else if destination == item.owner {
            let source = self.document(&mut documents, &item.owner, now)?;
            *source
                .items
                .find_mut(|saved| saved["id"] == item.id)
                .expect("changed queue item") = row;
            published.commit();
        } else {
            let source = self.document(&mut documents, &item.owner, now)?;
            source.items.retain(|saved| saved["id"] != item.id);
            let target = self.document(&mut documents, destination, now)?;
            target.items.retain(|saved| saved["id"] != item.id);
            target.items.push(row);
            // Publish the new keeper first. If the source write fails, the
            // newer copy wins the store's ordinary duplicate reconciliation.
            let target = documents.remove(destination).expect("edited queue");
            published.commit();
            target.save(&self.store).map_err(storage_refusal)?;
        }
        for document in documents.into_values() {
            document.save(&self.store).map_err(storage_refusal)?;
        }
        // Publish every owner document before reclaiming old blobs. On an
        // uncertain commit the old and new documents may both refer to them.
        if let Err(error) = super::super::attachments::remove(&self.store, &item.id, &removed) {
            eprintln!("Work Queue: could not reclaim removed attachments: {error}");
        }
        Ok(answer)
    }

    /// A single edit needs neither a copy nor a diff of its owner's other items.
    pub(super) fn replace_item(&self, item: &Item, updated: Item, now: i64) -> Result<(), Refusal> {
        let row = updated.normalized();
        if storage::save_one(&self.store, &item.owner, &row).map_err(storage_refusal)? {
            return Ok(());
        }
        let mut document = self.read_owner(&item.owner, now)?;
        *document
            .items
            .find_mut(|saved| saved["id"] == item.id)
            .expect("changed queue item") = row;
        document.save(&self.store).map_err(storage_refusal)
    }

    pub(super) fn document<'a>(
        &self,
        documents: &'a mut std::collections::BTreeMap<String, Document>,
        owner: &str,
        now: i64,
    ) -> Result<&'a mut Document, Refusal> {
        use std::collections::btree_map::Entry;
        Ok(match documents.entry(owner.into()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(self.read_owner(owner, now)?),
        })
    }
}

fn take_files(row: &mut Value, given: Option<&Value>) -> Vec<String> {
    let Some(given) = given else {
        return Vec::new();
    };
    let names = given
        .as_array()
        .map_or(std::slice::from_ref(given), Vec::as_slice);
    let mut removed = Vec::new();
    let mut kept = store::array(row.get("files")).to_vec();
    kept.retain(|file| {
        if names.contains(&file["name"])
            && let Some(name) = file["name"].as_str()
        {
            removed.push(name.to_owned());
            false
        } else {
            true
        }
    });
    row["files"] = kept.into();
    removed
}

pub(super) fn item_name(item: &Item) -> String {
    if let Some(source) = item.source() {
        format!(
            "{} \"{}\"",
            source["ref"].as_str().unwrap_or_default(),
            item.title
        )
    } else if let Some(number) = item.number {
        format!("#{number} \"{}\"", item.title)
    } else {
        let waiting = item
            .saved
            .get("wanted")
            .and_then(Value::as_u64)
            .map_or_else(String::new, |number| format!(": asked for #{number}"));
        format!("\"{}\" ({}, no number yet{waiting})", item.title, item.id)
    }
}

fn change_or_remove(row: &mut Value, field: &str, value: Option<Value>) {
    if let Some(value) = value {
        row[field] = value;
    } else {
        row.as_object_mut().expect("queue item").remove(field);
    }
}

pub(super) fn pictures_to_remove<'a>(
    item: &Item,
    removals: &'a Value,
) -> Result<std::collections::HashSet<&'a str>, Refusal> {
    let invalid = || bad("Choose pictures to remove and try again.");
    let removals = removals
        .as_array()
        .filter(|removals| removals.len() <= 50)
        .ok_or_else(invalid)?;
    let images: Vec<_> = item
        .files
        .iter()
        .filter(|file| {
            file["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("image/"))
        })
        .collect();
    let mut urls = std::collections::HashSet::new();
    for removal in removals {
        let url = removal["url"].as_str().ok_or_else(invalid)?;
        let name = removal["name"].as_str().ok_or_else(invalid)?;
        let known = if let Some(anchor) = url.strip_prefix("kuvo-attachment:file/") {
            anchor.len() == 24
                && anchor
                    .bytes()
                    .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
                && images
                    .iter()
                    .any(|file| file["anchor"] == anchor && file["name"] == name)
        // COMPAT(2027-03-11): Resolve the earlier attachment URL. Goes when supported upgrades, restores and rollbacks no longer need the old records.
        } else if let Some(position) = url.strip_prefix("kuvo-attachment:legacy/") {
            (1..=3).contains(&position.len())
                && position.bytes().all(|ch| ch.is_ascii_digit())
                && position
                    .parse::<usize>()
                    .ok()
                    .and_then(|position| position.checked_sub(1))
                    .and_then(|index| images.get(index))
                    .is_some_and(|file| file["name"] == name)
        } else if let Some((index, encoded)) = url
            .strip_prefix("kuvo-attachment:draft/")
            .and_then(|draft| draft.split_once('/'))
        {
            !index.is_empty()
                && index.bytes().all(|ch| ch.is_ascii_digit())
                && !encoded.is_empty()
                && !encoded.contains('/')
                && percent_encoding::percent_decode_str(encoded)
                    .decode_utf8()
                    .is_ok_and(|decoded| decoded == name)
                && images.iter().any(|file| file["name"] == name)
        } else {
            false
        };
        if known {
            urls.insert(url);
        }
    }
    Ok(urls)
}

/// One graph for a whole request. Each following directive sees the edges
/// already planned, including links stored on the other end.
pub(super) struct Relations<'a> {
    item: &'a Item,
    live: std::collections::HashMap<&'a str, &'a Item>,
    parents: std::collections::HashMap<&'a str, &'a str>,
    kinds: std::collections::HashMap<&'a str, &'a str>,
}

impl<'a> Relations<'a> {
    pub(super) fn new(all: &'a [Arc<Item>], item: &'a Item) -> Self {
        use crate::queue::refs::{direct, inverse, parents};
        let live = all.iter().filter(|row| row.removed.is_none())
            .map(|row| (row.id.as_str(), row.as_ref())).collect::<std::collections::HashMap<_, _>>();
        let mut kinds = direct(item).filter(|(id, _)| live.contains_key(id)).collect::<std::collections::HashMap<_, _>>();
        for other in live.values() {
            for (target, kind) in direct(other) {
                if target == item.id && let Some(reverse) = inverse(kind) {
                    kinds.entry(other.id.as_str()).or_insert(reverse);
                }
            }
        }
        Self { item, live, parents: parents(all), kinds }
    }

    pub(super) fn parent(&self) -> Option<&'a str> {
        self.parents.get(self.item.id.as_str()).copied()
    }

    pub(super) fn kind(&self, id: &str) -> Option<&str> {
        self.kinds.get(id).copied()
    }

    pub(super) fn set(
        &mut self,
        changes: &mut replace::Changes,
        other: &str,
        kind: Option<&'static str>,
        now: i64,
        who: &Value,
    ) -> Result<&'a Item, Refusal> {
        let item = self.item;
        if item.removed.is_some() {
            return Err(bad("Choose two items that are still in the Work Queue."));
        }
        let other = *self.live.get(other)
            .ok_or_else(|| bad("Choose an item kept on the same computer and try again."))?;
        if other.id == item.id {
            return Err(bad("Choose a different item."));
        }
        if let Some(relation @ ("sub-of" | "parent-of")) = kind {
            let (child, parent) = if relation == "sub-of" { (item, other) } else { (other, item) };
            if let Some(&current) = self.parents.get(child.id.as_str()).filter(|id| **id != parent.id) {
                return Err(bad(format!(
                    "{} is a sub-item of {} already: take it off there first.",
                    item_name(child), item_name(self.live[current])
                )));
            }
            let mut above = Some(parent.id.as_str());
            let mut steps = 0;
            while let Some(id) = above {
                if id == child.id || steps > self.parents.len() {
                    return Err(bad("That would make an item a sub-item of itself."));
                }
                above = self.parents.get(id).copied();
                steps += 1;
            }
        }
        match self.kinds.remove(other.id.as_str()) {
            Some("sub-of") => { self.parents.remove(item.id.as_str()); }
            Some("parent-of") => { self.parents.remove(other.id.as_str()); }
            _ => {}
        }
        let (holder, counterpart) = if item.id < other.id { (item, other) } else { (other, item) };
        let saved = changes.row(holder);
        let mut links = saved.get_mut("relations").and_then(Value::as_array_mut)
            .map(std::mem::take).unwrap_or_default();
        links.retain(|link| link["item"] != counterpart.id);
        if let Some(kind) = kind {
            self.kinds.insert(&other.id, kind);
            match kind {
                "sub-of" => { self.parents.insert(&item.id, &other.id); }
                "parent-of" => { self.parents.insert(&other.id, &item.id); }
                _ => {}
            }
            let kept = if holder.id == item.id { kind } else {
                crate::queue::refs::inverse(kind).expect("validated relation kind")
            };
            links.push(json!({"item":counterpart.id,"kind":kept}));
        }
        if links.is_empty() {
            saved.as_object_mut().expect("queue item").remove("relations");
        } else {
            saved["relations"] = links.into();
        }
        let event = match kind {
            Some(kind) => json!({"at":now,"by":who,"kind":"related","item":other.id,"relation":kind}),
            None => json!({"at":now,"by":who,"kind":"unrelated","item":other.id}),
        };
        append_event(changes.row(item), event);
        Ok(other)
    }
}

/// A comment as sent (`{text, replyTo?}`): its words, and the note it answers, by when that was
/// written. A reply answers a comment, never another reply.
fn comment_of(said: &Value, item: &Item) -> Result<(String, Option<f64>), Refusal> {
    let words = text(&said["text"], 20_000, "The comment")?.trim().to_owned();
    if words.is_empty() {
        return Err(bad("A comment can't be empty."));
    }
    let reply = match said.get("replyTo") {
        None | Some(Value::Null) => None,
        Some(at) => {
            let at = at.as_f64().filter(|at| item.notes.iter().any(|note| note["at"].as_f64() == Some(*at) && note.get("replyTo").is_none()));
            Some(at.ok_or_else(|| bad("That comment isn't there any more."))?)
        }
    };
    Ok((words, reply))
}
