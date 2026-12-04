mod restore;

pub(super) use restore::{ROUTE as RESTORE_ROUTE, Restores};

use super::{
    migration,
    store::{
        self, COLORS, Error, LABELS, Store, array, label_id, limit, plain_name,
    },
};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_work_queue_labels as get, post_kuvo_work_queue_labels as post,
};
use kuvo_server::{Access, Caller, Refusal, Registry, RouteReply};
use kuvo_setup::{QueueLabel, QueueLabelLibrary, QueueSetup, SetupHandle};
use kuvo_store::{
    format::Fields,
    locks::{OnBusy, OwnedLock, StaleLock},
};
use serde_json::{Value, json};
use std::{collections::HashSet, path::PathBuf, time::Duration};
use unicode_normalization::UnicodeNormalization;

pub(super) const EDIT_ROUTE: &str = "kuvo/work-queue/labels";

struct Kept {
    library: QueueLabelLibrary,
    metadata: Fields,
}

pub(super) fn shown(store: &Store, setup: Option<&QueueSetup>) -> Result<Vec<QueueLabel>, Error> {
    if let Some(accepted) = setup.and_then(|setup| setup.labels.as_ref()) {
        return Ok(accepted
            .library
            .labels
            .iter()
            .filter_map(|label| clean_label(&label.id, &label.name, &label.color))
            .collect());
    }
    Ok(local(store, setup)?.library.labels)
}

pub(super) fn clean_label(id: &str, name: &str, color: &str) -> Option<QueueLabel> {
    if !label_id(id) {
        return None;
    }
    let name = limit(&plain_name(name), 40);
    let name = if name.is_empty() {
        id[4..].to_owned()
    } else {
        name
    };
    Some(QueueLabel {
        id: id.into(),
        name,
        color: if COLORS.contains(&color) {
            color.into()
        } else {
            "graphite".into()
        },
    })
}

fn local(store: &Store, setup: Option<&QueueSetup>) -> Result<Kept, Error> {
    let metadata = store::read(&store.root.join("labels.json"), LABELS)?.unwrap_or_default();
    let current = match (metadata.get("removedSetup"), setup) {
        (Some(Value::Null), None) => true,
        (Some(Value::String(id)), Some(setup)) => setup.id == *id,
        _ => false,
    };
    let removed = if current {
        array(metadata.get("removed"))
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| label_id(id))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut seen: HashSet<_> = removed.iter().cloned().collect();
    let labels = array(metadata.get("labels"))
        .iter()
        .filter_map(|label| {
            let label = clean_label(
                label["id"].as_str()?,
                label["name"].as_str()?,
                label["color"].as_str().unwrap_or_default(),
            )?;
            seen.insert(label.id.clone()).then_some(label)
        })
        .collect();
    Ok(Kept {
        library: QueueLabelLibrary { labels, removed },
        metadata,
    })
}

enum Edit {
    Add {
        name: String,
        slug: String,
        color: Option<String>,
    },
    Change {
        which: Value,
        name: Option<String>,
        color: Option<String>,
    },
    Remove {
        which: Value,
    },
}

impl Edit {
    fn parse(body: &Value) -> Result<Self, String> {
        if let Some(add) = body["add"].as_str() {
            let name = limit(&plain_name(add), 40);
            if name.is_empty() {
                return Err("Say what the label is called.".into());
            }
            let slug = slug_of(&name);
            if slug.is_empty() {
                return Err(format!(
                    "{name} can't be a label's name: use letters or numbers."
                ));
            }
            let color = body
                .get("color")
                .filter(|color| !color.is_null() && color.as_str() != Some(""))
                .map(color_of)
                .transpose()?;
            Ok(Self::Add { name, slug, color })
        } else if let Some(which) = body.get("change") {
            let name = body.get("name").map(|value| {
                limit(
                    &plain_name(&if value.is_null() {
                        String::new()
                    } else {
                        words(value)
                    }),
                    40,
                )
            });
            if let Some(name) = &name {
                if name.is_empty() {
                    return Err("A label's name can't be empty.".into());
                }
                if slug_of(name).is_empty() {
                    return Err(format!(
                        "{name} can't be a label's name: use letters or numbers."
                    ));
                }
            }
            let color = body.get("color").map(color_of).transpose()?;
            if name.is_none() && color.is_none() {
                return Err("Say its new name (name), its new colour (color), or both.".into());
            }
            Ok(Self::Change {
                which: which.clone(),
                name,
                color,
            })
        } else if let Some(which) = body.get("remove") {
            Ok(Self::Remove {
                which: which.clone(),
            })
        } else {
            Err("Send {add, color?}, {change, name?, color?} or {remove}.".into())
        }
    }

    fn apply(&self, library: &mut QueueLabelLibrary) -> Result<QueueLabel, String> {
        match self {
            Self::Add { name, slug, color } => {
                if named(&library.labels, &Value::String(name.clone())).is_some() {
                    return Err(format!("There's a label called {name} already."));
                }
                if library.labels.len() >= 60 {
                    return Err("There are 60 labels already: remove one first.".into());
                }
                let mut id = format!("lbl_{slug}");
                for index in 2.. {
                    if !library.removed.contains(&id)
                        && !library.labels.iter().any(|label| label.id == id)
                    {
                        break;
                    }
                    id = format!("lbl_{}-{index}", limit(slug, 36));
                }
                let color = color.clone().unwrap_or_else(|| {
                    COLORS[..COLORS.len() - 1]
                        .iter()
                        .min_by_key(|color| {
                            library
                                .labels
                                .iter()
                                .filter(|label| label.color == **color)
                                .count()
                        })
                        .expect("Work Queue label colors")
                        .to_string()
                });
                let label = QueueLabel {
                    id,
                    name: name.clone(),
                    color,
                };
                library.labels.push(label.clone());
                Ok(label)
            }
            Self::Change { which, name, color } => {
                let index = named_or_missing(&library.labels, which)?;
                if let Some(name) = name
                    && named(&library.labels, &Value::String(name.clone()))
                        .is_some_and(|other| other != index)
                {
                    return Err(format!("There's a label called {name} already."));
                }
                let label = &mut library.labels[index];
                if let Some(name) = name {
                    label.name.clone_from(name);
                }
                if let Some(color) = color {
                    label.color.clone_from(color);
                }
                Ok(label.clone())
            }
            Self::Remove { which } => {
                let index = named_or_missing(&library.labels, which)?;
                let label = library.labels.remove(index);
                if !library.removed.contains(&label.id) {
                    library.removed.push(label.id.clone());
                }
                Ok(label)
            }
        }
    }

    fn removal(&self) -> bool {
        matches!(self, Self::Remove { .. })
    }
}

pub(super) fn named(labels: &[QueueLabel], which: &Value) -> Option<usize> {
    let text = which.as_str()?.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    labels
        .iter()
        .position(|label| label.id == text)
        .or_else(|| {
            labels
                .iter()
                .position(|label| label.name.to_lowercase() == text)
        })
}

fn named_or_missing(labels: &[QueueLabel], which: &Value) -> Result<usize, String> {
    named(labels, which).ok_or_else(|| {
        let text = if which.is_null() {
            String::new()
        } else {
            words(which)
        };
        format!("There's no label {text}.")
    })
}

fn slug_of(name: &str) -> String {
    let normalized = name.to_lowercase().nfkd().collect::<String>();
    let words = normalized
        .split(|ch: char| !ch.is_ascii_lowercase() && !ch.is_ascii_digit())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    limit(&words, 40)
}

fn color_of(value: &Value) -> Result<String, String> {
    let name = value.as_str().unwrap_or_default().trim().to_lowercase();
    if matches!(name.as_str(), "gray" | "grey") {
        return Ok("graphite".into());
    }
    if COLORS.contains(&name.as_str()) {
        return Ok(name);
    }
    Err(format!(
        "{} isn't a label's colour: use {}.",
        words(value),
        COLORS.join(", ")
    ))
}

fn words(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    words(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        _ => value.to_string(),
    }
}

pub(super) fn strip(store: &Store, removed: &[String]) -> Result<(), Error> {
    strip_as(store, removed, None)
}

fn strip_as(store: &Store, removed: &[String], actor: Option<&Value>) -> Result<(), Error> {
    if removed.is_empty() {
        return Ok(());
    }
    migration::migrate(&store.root)?;
    let _queues = store::exclusive(&store.root.join(".lock"), Duration::from_secs(3))?;
    super::copies::files::recover_transition(store)?;
    strip_locked(store, removed, actor)
}

type OwnerDocuments = Vec<(PathBuf, Fields)>;

/// Read the whole authoritative queue before changing any row. A later unreadable
/// owner is not permission to unlabel the earlier owners or retire the shared label.
fn owner_documents(store: &Store) -> Result<OwnerDocuments, Error> {
    let mut documents = Vec::new();
    for file in super::storage::owner_files(&store.root.join("queues"))? {
        let Some(owner) = file
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| store::owner_id(name))
        else {
            continue;
        };
        if let Some(fields) = store::read_owner_fields(&file, owner)? {
            documents.push((file, fields));
        }
    }
    Ok(documents)
}

async fn prepare_strip(store: Store) -> Result<(OwnedLock, OwnerDocuments), Refusal> {
    super::routes::blocking(move || {
        let guard = store::exclusive(&store.root.join(".lock"), Duration::from_secs(3))?;
        super::copies::files::recover_transition(&store)?;
        let documents = owner_documents(&store)?;
        Ok((guard, documents))
    })
    .await
}

fn strip_locked(store: &Store, removed: &[String], actor: Option<&Value>) -> Result<(), Error> {
    strip_documents(store, owner_documents(store)?, removed, actor)
}

fn strip_documents(
    store: &Store,
    documents: OwnerDocuments,
    removed: &[String],
    actor: Option<&Value>,
) -> Result<(), Error> {
    let now = jiff::Timestamp::now().as_millisecond();
    for (file, mut fields) in documents {
        let before = array(fields.get("items")).to_vec();
        let mut changed = false;
        for item in fields
            .get_mut("items")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(labels) = item.get_mut("labels").and_then(Value::as_array_mut) {
                let before = labels.len();
                labels.retain(|label| {
                    !label
                        .as_str()
                        .is_some_and(|label| removed.iter().any(|id| id == label))
                });
                if before != labels.len() {
                    changed = true;
                    if let Some(actor) = actor {
                        super::items::append_event(
                            item,
                            json!({"at":now,"by":actor,"kind":"edited","fields":["labels"]}),
                        );
                        item["updated"] = json!({"at":now,"by":actor});
                    }
                }
            }
        }
        if changed {
            let owner = file.file_stem().unwrap().to_str().unwrap();
            if migration::split(&store.root)? {
                super::copies::files::save_local_owner(store, owner, &before, array(fields.get("items")))?;
            } else {
                super::storage::save_owner(&file, owner, fields, false)?;
            }
        }
    }
    Ok(())
}

fn local_save(store: &Store, edit: Edit) -> Result<Value, Refusal> {
    let removal = edit.removal();
    let (changed, labels) = local_change(store, edit, None)?;
    Ok(answer(labels, changed, removal))
}

fn local_change(
    store: &Store,
    edit: Edit,
    actor: Option<&Value>,
) -> Result<(QueueLabel, Vec<QueueLabel>), Refusal> {
    migration::migrate(&store.root).map_err(super::routes::storage_refusal)?;
    if let Edit::Remove { which } = &edit {
        let kept = local(store, None).map_err(super::routes::storage_refusal)?;
        let index = named_or_missing(&kept.library.labels, which).map_err(bad)?;
        strip_as(store, &[kept.library.labels[index].id.clone()], actor)
            .map_err(super::routes::storage_refusal)?;
    }
    let _lock = StaleLock::acquire(
        &store.root.join(".labels.lock"),
        Duration::from_secs(10),
        Duration::from_secs(3),
        OnBusy::Refuse,
    )
    .map_err(super::routes::internal)?;
    let mut kept = local(store, None).map_err(super::routes::storage_refusal)?;
    let done = edit.apply(&mut kept.library).map_err(bad)?;
    let mut fields = Fields::from_iter([("labels".into(), json!(kept.library.labels))]);
    if !kept.library.removed.is_empty() {
        fields.insert("removed".into(), json!(kept.library.removed));
        fields.insert("removedSetup".into(), Value::Null);
    }
    let from_primary: Vec<_> = array(kept.metadata.get("fromPrimary"))
        .iter()
        .filter(|id| {
            id.as_str()
                .is_some_and(|id| kept.library.labels.iter().any(|label| label.id == id))
        })
        .collect();
    if !from_primary.is_empty() {
        fields.insert("fromPrimary".into(), json!(from_primary));
    }
    for name in ["primary", "primaryAt"] {
        if let Some(value) = kept.metadata.remove(name) {
            fields.insert(name.into(), value);
        }
    }
    store::write(&store.root.join("labels.json"), LABELS, fields)
        .map_err(super::routes::internal)?;
    Ok((done, kept.library.labels))
}

fn answer(labels: Vec<QueueLabel>, done: QueueLabel, removal: bool) -> Value {
    let mut value = json!({"labels": labels});
    if !removal {
        value["label"] = json!(done);
    }
    value
}

fn bad(message: String) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}

fn changed_library(
    store: &Store,
    selected: QueueSetup,
    edit: Edit,
) -> Result<(QueueLabelLibrary, QueueLabel), Refusal> {
    migration::migrate(&store.root).map_err(super::routes::storage_refusal)?;
    let mut library = match selected.labels {
        Some(accepted) => accepted.library,
        None => {
            local(store, Some(&selected))
                .map_err(super::routes::storage_refusal)?
                .library
        }
    };
    let changed = edit.apply(&mut library).map_err(bad)?;
    Ok((library, changed))
}

async fn managed_value(
    store: Store,
    setup: SetupHandle,
    selected: QueueSetup,
    caller: Option<Caller>,
    edit: Edit,
) -> Result<Value, Refusal> {
    let removal = edit.removal();
    let fixture = store.clone();
    let selection = selected.clone();
    let (library, done) =
        tokio::task::spawn_blocking(move || changed_library(&fixture, selection, edit))
            .await
            .map_err(super::routes::internal)??;
    let prepared = if removal {
        Some(prepare_strip(store.clone()).await?)
    } else {
        None
    };
    let receipt = if let Some(caller) = caller {
        setup
            .save_queue_labels(&caller, &selected, library.clone())
            .await?
    } else {
        setup
            .save_queue_labels_on_this_computer(&selected, library.clone())
            .await?
    };
    if let Some((guard, documents)) = prepared {
        let gone = done.id.clone();
        let store = store.clone();
        super::routes::blocking(move || {
            let _guard = guard;
            strip_documents(&store, documents, &[gone], None)
        })
        .await?;
    }
    let mut response = answer(library.labels, done, removal);
    let fields = response.as_object_mut().expect("Work Queue label reply");
    fields.extend([
        ("setup".into(), receipt.setup.into()),
        ("epoch".into(), receipt.epoch.into()),
        ("operation".into(), receipt.operation.into()),
        ("status".into(), receipt.status.into()),
        ("proof".into(), json!(receipt.proof)),
    ]);
    Ok(response)
}

fn with_receipt(mut value: Value) -> Result<RouteReply<post::Spec>, Refusal> {
    let fields = value
        .as_object_mut()
        .ok_or_else(|| super::routes::internal("Invalid Work Queue label answer."))?;
    let receipt: Vec<_> = ["setup", "epoch", "operation", "status", "proof"]
        .into_iter()
        .filter_map(|key| Some((key, fields.remove(key)?)))
        .collect();
    let typed =
        serde_json::from_value::<post::Status200>(value).map_err(super::routes::internal)?;
    RouteReply::json_with::<200>(typed, receipt).map_err(super::routes::internal)
}

pub(super) async fn peer_edit(
    store: &Store,
    setup: &SetupHandle,
    body: Value,
) -> Result<Value, Refusal> {
    let selected = setup
        .queue_setup()
        .filter(|setup| setup.main_here)
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::CONFLICT,
                "This computer couldn’t confirm it owns that record.",
            )
        })?;
    let edit = Edit::parse(&body).map_err(bad)?;
    managed_value(store.clone(), setup.clone(), selected, None, edit).await
}

pub(super) fn register(
    registry: &mut Registry,
    store: Store,
    setup: SetupHandle,
    forward: super::acts::Acts,
) {
    let here = store.clone();
    let accepted = setup.clone();
    registry.register::<get::Spec, _, _>(Access::Any, move |_| {
        let store = here.clone();
        let selected = accepted.queue_setup();
        async move {
            super::routes::blocking(move || {
                Ok(json!({"labels": shown(&store, selected.as_ref())?}))
            })
            .await
            .and_then(super::routes::typed)
        }
    });

    registry.register::<post::Spec, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let setup = setup.clone();
        let forward = forward.clone();
        async move {
            let caller = call.request.caller;
            if !super::routes::work_queue_client(&caller) {
                return Err(Refusal::new(StatusCode::FORBIDDEN,
                    "Only Kuvo Code on your Mac or iPhone can do this: agents change the Work Queue with their tools."));
            }
            let body = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
            let edit = Edit::parse(&body).map_err(bad)?;
            if let Some(selected) = setup.queue_setup() {
                if !selected.main_here
                    && super::routes::local_work_queue_app(&caller)
                    && let Some((main, computer)) = forward.legacy_label_main(&selected.primary)
                {
                    let saved = forward.owner_write(main, computer, EDIT_ROUTE, body).await?;
                    return with_receipt(saved);
                }
                return with_receipt(managed_value(store, setup, selected, Some(caller), edit).await?);
            }
            tokio::task::spawn_blocking(move || local_save(&store, edit)).await
                .map_err(super::routes::internal)?.and_then(super::routes::typed)
        }
    });
}

pub(super) async fn tool(
    store: &Store,
    setup: &SetupHandle,
    args: Value,
    who: Value,
) -> Result<Value, Refusal> {
    use super::{
        items::status_of,
        status::{PRIORITIES, STATUSES},
    };
    let statuses = STATUSES
        .iter()
        .map(|status| status.name)
        .collect::<Vec<_>>()
        .join(", ");
    let priorities = PRIORITIES
        .iter()
        .map(|priority| priority.name)
        .collect::<Vec<_>>()
        .join(", ");
    let kept = setup.queue_setup();
    let asked = ["add", "rename", "recolor", "remove"]
        .into_iter()
        .filter(|key| {
            args[*key]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
        })
        .collect::<Vec<_>>();
    let listed = |labels: &[QueueLabel]| {
        if labels.is_empty() {
            "none yet".into()
        } else {
            labels
                .iter()
                .map(|label| format!("{} ({})", label.name, label.color))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let Some(action) = asked.first().copied() else {
        let store = store.clone();
        let labels = super::routes::blocking(move || shown(&store, kept.as_ref())).await?;
        return Ok(
            json!({"isError":false,"text":format!("Labels (one set for every queue; an item carries several): {}. Statuses aren't labels: {statuses}. Priorities: {priorities}.",listed(&labels))}),
        );
    };
    if asked.len() > 1 {
        return Err(bad(
            "One change a call: add, rename (with to), recolor (with color) or remove.".into(),
        ));
    }
    if status_of(&args["add"]).is_ok() || status_of(&args["to"]).is_ok() {
        return Err(bad(format!(
            "{} is a status, not a label: set it on an item with status.",
            args["add"]
                .as_str()
                .or_else(|| args["to"].as_str())
                .unwrap_or_default()
        )));
    }
    let supplied = match action {
        "add" => json!({"add":args["add"],"color":args["color"]}),
        "rename"
            if args["to"]
                .as_str()
                .is_some_and(|name| !name.trim().is_empty()) =>
        {
            json!({"change":args["rename"],"name":args["to"]})
        }
        "rename" => return Err(bad("Say its new name (to).".into())),
        "recolor"
            if args["color"]
                .as_str()
                .is_some_and(|color| !color.trim().is_empty()) =>
        {
            json!({"change":args["recolor"],"color":args["color"]})
        }
        "recolor" => return Err(bad("Say its new colour (color).".into())),
        "remove" => json!({"remove":args["remove"]}),
        _ => unreachable!(),
    };
    let edit = Edit::parse(&supplied).map_err(bad)?;
    let store_owned = store.clone();
    let selected = kept.clone();
    let (done, next, save) = if let Some(selected) = selected {
        let expected = selected.clone();
        let (library, changed) =
            tokio::task::spawn_blocking(move || changed_library(&store_owned, expected, edit))
                .await
                .map_err(super::routes::internal)??;
        let prepared = if action == "remove" {
            Some(prepare_strip(store.clone()).await?)
        } else {
            None
        };
        let save = setup
            .save_queue_labels_on_this_computer(&selected, library.clone())
            .await?;
        if let Some((guard, documents)) = prepared {
            let removed = [changed.id.clone()];
            let store = store.clone();
            super::routes::blocking(move || {
                let _guard = guard;
                strip_documents(&store, documents, &removed, Some(&who))
            })
            .await?;
        }
        (changed, library.labels, Some(save))
    } else {
        let (label, labels) =
            tokio::task::spawn_blocking(move || local_change(&store_owned, edit, Some(&who)))
                .await
                .map_err(super::routes::internal)??;
        (label, labels, None)
    };
    let verb = match action {
        "add" => "Made",
        "remove" => "Removed (and took off every item here)",
        _ => "Changed",
    };
    let text = format!(
        "{verb} the label {}. Labels now: {}.",
        done.name,
        listed(&next)
    );
    if let Some(save) = save {
        let serialized = serde_json::to_string(&save).map_err(super::routes::internal)?;
        Ok(
            json!({"isError":false, "text":format!("{text} Save receipt: {serialized}"), "save":save}),
        )
    } else {
        Ok(json!({"isError":false, "text":text}))
    }
}
