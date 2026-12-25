mod restore;

pub(super) use restore::{ROUTE as RESTORE_ROUTE, Restores};

use super::{
    copies::files::Row,
    saved::Place,
    store::{COLORS, Error, QueueLock, Store, array, label_id, limit, plain_name},
};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_work_queue_labels as get, post_kuvo_work_queue_labels as post,
};
use kuvo_server::{Access, Caller, Refusal, Registry, RouteReply};
use kuvo_setup::{LabelsNotSaved, QueueLabel, QueueLabelLibrary, QueueSetup, Receipt, SetupHandle};
use kuvo_store::{format::Fields, work_queue::state};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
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

/// What queue_add says of an item added without a label: that it has none, and the labels there
/// are to give it one with. Nothing where the user has no labels.
pub(super) fn unlabelled(labels: &[QueueLabel]) -> Option<String> {
    if labels.is_empty() {
        return None;
    }
    let names = labels.iter().map(|label| label.name.as_str()).collect::<Vec<_>>().join(", ");
    Some(format!("It has no label. The labels are: {names}. Give it one that fits with queue_update (labels)."))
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
    let metadata = store.fields(state::LABELS)?;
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

#[track_caller]
fn turn(store: &Store) -> Result<QueueLock, Error> {
    Ok(QueueLock::take_by(&store.root, true, std::panic::Location::caller())?)
}

/// Takes the labels off this computer's own items.
pub(super) fn strip(store: &Store, removed: &[String]) -> Result<(), Error> {
    if removed.is_empty() {
        return Ok(());
    }
    let _turn = turn(store)?;
    strip_in_turn(store, removed, None)
}

fn strip_in_turn(store: &Store, removed: &[String], actor: Option<&Value>) -> Result<(), Error> {
    let now = kuvo_store::now_ms();
    let mut rows = Vec::new();
    for item in store.view()?.items(&Place::Own).iter() {
        let carries = |label: &Value| label.as_str().is_some_and(|label| removed.iter().any(|id| id == label));
        if !array(item.saved.get("labels")).iter().any(carries) {
            continue;
        }
        let mut row = Value::Object((*item.saved).clone());
        row["labels"].as_array_mut().expect("labels").retain(|label| !carries(label));
        if let Some(actor) = actor {
            super::items::append_event(&mut row, json!({"at":now,"by":actor,"kind":"edited","fields":["labels"]}));
            row["updated"] = json!({"at":now,"by":actor});
        }
        rows.push(Row { owner: item.owner.clone(), item: row });
    }
    store.save_items(Place::Own, rows, Vec::new())
}

fn local_save(store: &Store, edit: Edit) -> Result<Value, Refusal> {
    let removal = edit.removal();
    let (changed, labels) = local_change(store, edit, None)?;
    Ok(answer(labels, changed, removal))
}

/// A removal takes the label off the list and off every item, or neither.
fn local_change(store: &Store, edit: Edit, actor: Option<&Value>) -> Result<(QueueLabel, Vec<QueueLabel>), Refusal> {
    let _turn = turn(store).map_err(super::routes::storage_refusal)?;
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
    store.change(|| {
        store.put_state(state::LABELS, &fields)?;
        if edit.removal() { strip_in_turn(store, std::slice::from_ref(&done.id), actor)? }
        Ok::<_, Error>(())
    }).map_err(super::routes::storage_refusal)?;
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
    edit: &Edit,
) -> Result<(QueueLabelLibrary, QueueLabel), Refusal> {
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

/// How long a label change goes on being made anew on the newest list, when others keep being
/// accepted before it.
const OUTRUN_FOR: Duration = Duration::from_secs(10);

/// Changes the setup's labels: prepared on the list as it's known here and saved only if that's
/// still the newest. Two made at the same moment on two computers both hold: the later is made
/// again on the list with the first in it.
async fn managed_change(
    store: &Store,
    setup: &SetupHandle,
    mut selected: QueueSetup,
    caller: Option<&Caller>,
    edit: Edit,
    actor: Option<Value>,
) -> Result<(QueueLabel, Vec<QueueLabel>, Receipt), Refusal> {
    let edit = std::sync::Arc::new(edit);
    let until = tokio::time::Instant::now() + OUTRUN_FOR;
    loop {
        match managed_once(store, setup, &selected, caller, edit.clone(), actor.clone()).await {
            Err(LabelsNotSaved::Outrun(refusal)) => {
                let left = until.saturating_duration_since(tokio::time::Instant::now());
                selected = setup.queue_labels_after(&selected, left).await.ok_or(refusal)?;
            }
            done => return Ok(done?),
        }
    }
}

async fn managed_once(
    store: &Store,
    setup: &SetupHandle,
    selected: &QueueSetup,
    caller: Option<&Caller>,
    edit: std::sync::Arc<Edit>,
    actor: Option<Value>,
) -> Result<(QueueLabel, Vec<QueueLabel>, Receipt), LabelsNotSaved> {
    let removal = edit.removal();
    let fixture = store.clone();
    let selection = selected.clone();
    let (library, done) =
        tokio::task::spawn_blocking(move || changed_library(&fixture, selection, &edit))
            .await
            .map_err(super::routes::internal)??;
    // (Until the items are without it, so the round that follows the setup's labels doesn't take it
    // off them first, in no one's name.)
    let _removing = if removal { Some(store.removing_labels().await) } else { None };
    let receipt = if let Some(caller) = caller {
        setup
            .save_queue_labels(caller, selected, library.clone())
            .await?
    } else {
        setup
            .save_queue_labels_on_this_computer(selected, library.clone())
            .await?
    };
    if removal {
        let gone = done.id.clone();
        let store = store.clone();
        super::routes::blocking(move || {
            let _turn = turn(&store)?;
            strip_in_turn(&store, &[gone], actor.as_ref())
        })
        .await?;
    }
    Ok((done, library.labels, receipt))
}

async fn managed_value(
    store: Store,
    setup: SetupHandle,
    selected: QueueSetup,
    caller: Option<Caller>,
    edit: Edit,
) -> Result<Value, Refusal> {
    let removal = edit.removal();
    let (done, labels, receipt) = managed_change(&store, &setup, selected, caller.as_ref(), edit, None).await?;
    let mut response = answer(labels, done, removal);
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
                    "Only the Kuvo app can do this. Agents change the Work Queue with their tools."));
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
    let (done, next, save) = if let Some(selected) = kept {
        let (changed, labels, save) = managed_change(store, setup, selected, None, edit, Some(who)).await?;
        (changed, labels, Some(save))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_label_goes_from_the_list_and_every_item_and_no_other_does() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let edit = |body: Value| local_save(&store, Edit::parse(&body).unwrap()).ok().unwrap();
        for name in ["Bug", "Kept"] { edit(json!({"add":name})); }
        let rows = (1..=6).map(|number| Row {
            owner: ["ses_one", "ses_two", "usr_you"][number % 3].into(),
            item: json!({"id":format!("wqi_{number:020}"),"title":"Sow","status":"todo","labels":["lbl_bug","lbl_kept"]}),
        }).collect();
        store.save_items(Place::Own, rows, Vec::new()).unwrap();

        edit(json!({"remove":"Bug"}));
        drop(store);
        let store = Store::new(home.path());
        assert_eq!(shown(&store, None).unwrap().iter().map(|label| label.id.as_str()).collect::<Vec<_>>(), ["lbl_kept"]);
        assert_eq!(local(&store, None).unwrap().library.removed, ["lbl_bug"]);
        let items = store.shared_items().unwrap();
        assert_eq!(items.len(), 6);
        assert!(items.iter().all(|item| item.labels == ["lbl_kept"]));
    }
}
