//! Note identity and changes, shared by the app and attributed agent writes.

use super::*;

pub(in crate::queue) fn id(item: &str, index: usize, note: &Value) -> String {
    note["id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| key(json!([item, index, note["at"], note["by"], note["text"]])))
}

/// Old notes receive numbers in their original order; a number already given to
/// a note is never reused, including after deletion or the 200-note cap.
pub(in crate::queue) fn identify(item: &str, notes: &mut [Value], high: u64) -> u64 {
    let mut high = notes
        .iter()
        .filter_map(|note| note["number"].as_u64())
        .fold(high, u64::max);
    for (index, note) in notes
        .iter_mut()
        .filter(|note| {
            note["at"].is_number() && note["text"].is_string() && store::who(&note["by"]).is_some()
        })
        .enumerate()
    {
        if !note["id"].is_string() {
            note["id"] = id(item, index, note).into();
        }
        if note["number"].as_u64().is_none() {
            high = high.saturating_add(1);
            note["number"] = high.into();
        }
    }
    high
}

pub(super) fn identify_row(row: &mut Value) {
    let mut notes = store::array(row.get("notes")).to_vec();
    let high = identify(
        row["id"].as_str().unwrap_or_default(),
        &mut notes,
        row["noteSequence"].as_u64().unwrap_or(0),
    );
    row["noteSequence"] = high.into();
    row["notes"] = notes.into();
}

pub(super) fn changing(fields: &Value) -> bool {
    fields.get("noteEdit").is_some() || fields.get("noteDelete").is_some()
}

/// A note change is a separate operation. In particular it is not an append or
/// a general offline draft, whose conflict and replay rules are different.
pub(super) fn validate(fields: &Value) -> Result<(), Refusal> {
    if changing(fields)
        && (fields.get("noteEdit").is_some() && fields.get("noteDelete").is_some()
            || fields.as_object().is_none_or(|fields| {
                fields.keys().any(|name| {
                    !matches!(
                        name.as_str(),
                        "item" | "noteEdit" | "noteDelete" | "ifUpdated" | "operation"
                    )
                })
            }))
    {
        return Err(bad(
            "Edit or delete one note at a time, separately from other item changes.",
        ));
    }
    Ok(())
}

pub(super) fn change(
    row: &mut Value,
    fields: &Value,
    who: &Value,
    now: i64,
) -> Result<(), Refusal> {
    if !changing(fields) {
        return Ok(());
    }
    validate(fields)?;
    let edit = fields.get("noteEdit");
    let target = edit
        .or_else(|| fields.get("noteDelete"))
        .expect("note change");
    let target = target["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad("Name the note by its id."))?;
    let item = row["id"].as_str().unwrap_or_default();
    let mut notes = store::array(row.get("notes")).to_vec();
    let high = identify(item, &mut notes, row["noteSequence"].as_u64().unwrap_or(0));
    let index = notes
        .iter()
        .position(|note| note["id"] == target)
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::CONFLICT,
                "That note isn't there any more. Read the item again.",
            )
        })?;
    let note = &mut notes[index];
    if who["user"] != true
        && !who["session"]
            .as_str()
            .is_some_and(|session| note["by"]["session"] == session)
    {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Only the note's author or the user can change it.",
        ));
    }
    let kind = if let Some(edit) = edit {
        let words = text(&edit["text"], 20_000, "The note")?.trim().to_owned();
        if words.is_empty() {
            return Err(bad("A note can't be empty."));
        }
        note["text"] = words.into();
        "note-edited"
    } else {
        // Replies stay as their own notes; the app already shows orphaned replies
        // as comments, and the tool no longer shows a reply-to number for them.
        notes.remove(index);
        "note-deleted"
    };
    row["noteSequence"] = high.into();
    row["notes"] = notes.into();
    append_event(row, json!({"at":now,"by":who,"kind":kind,"noteId":target}));
    Ok(())
}
