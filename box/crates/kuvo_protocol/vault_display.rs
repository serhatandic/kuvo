//! Display-only computer names from the Rust box's roster.
use super::{Answers, Child, Compound, Shape, shape::Field};
use std::error::Error;

fn field<'a>(shape: &'a mut Shape, name: &str) -> Option<&'a mut Shape> {
    let Shape::Compound(Compound::Object(fields)) = shape else { return None };
    let Child::Owned(child) = &mut fields.0.to_mut().iter_mut().find(|f| f.name == name)?.shape else { return None };
    Some(child)
}

fn list(shape: &mut Shape) -> Option<&mut Shape> {
    let Shape::Compound(Compound::List(Child::Owned(item))) = shape else { return None };
    Some(item)
}

fn add(shape: &mut Shape, name: &str, kind: &str) -> Result<(), Box<dyn Error>> {
    let Shape::Compound(Compound::Object(fields)) = shape else {
        return Err("The exported vault display object has changed".into());
    };
    fields.0.to_mut().push(Field {
        name: name.to_owned().into(),
        optional: true,
        shape: serde_json::from_value(serde_json::json!(kind))?,
    });
    Ok(())
}

fn save_conflict() -> serde_json::Value {
    serde_json::json!({"object":{
        "name":"string", "notice":"string", "copy":"string", "keepBoth":"string",
        "replace?":"string", "replaceTitle":"string"
    }})
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported vault display shape has changed";
    let reply = answers.routes.iter_mut().find(|route| route.route == "POST kuvo/vault/asks/:id").ok_or_else(mismatch)?;
    reply.answers.insert(409, serde_json::from_value(serde_json::json!({"object":{
        "message":"string", "saveConflict?":save_conflict()
    }}))?);
    let add_key = answers.routes.iter_mut().find(|route| route.route == "POST kuvo/vault/items").ok_or_else(mismatch)?;
    add(add_key.answers.get_mut(&200).ok_or_else(mismatch)?, "revision", "string")?;
    for name in ["GET kuvo/vault", "GET kuvo/vault/grants", "POST kuvo/vault/grants"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let answer = route.answers.get_mut(&200).ok_or_else(mismatch)?;
        if name == "GET kuvo/vault" {
            let item = field(answer, "items").and_then(list).ok_or_else(mismatch)?;
            add(item, "onlyOnComputerName", "string")?;
            add(item, "onlyOnComputerAway", "bool")?;
        }
        let who = field(answer, "grants").and_then(list).and_then(|grant| field(grant, "who")).ok_or_else(mismatch)?;
        add(who, "computerName", "string")?;
    }
    for route in answers.routes.iter_mut().filter(|r| r.route.contains("kuvo/settings/")) {
        for answer in route.answers.values_mut() { extend_fields(answer)?; }
    }
    // A vault card for a command (`vault_run`, #5655): the whole command it runs.
    for route in answers.routes.iter_mut() {
        for answer in route.answers.values_mut() { extend_vault_cards(answer)?; }
    }
    // The same ask as the vault lists it: the command, and every item it gets.
    for name in ["GET kuvo/vault/asks", "GET kuvo/vault/asks/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let ask = route.answers.get_mut(&200).and_then(|answer| field(answer, "asks")).and_then(list).ok_or_else(mismatch)?;
        add(ask, "command", "string")?;
        // What kind of item a bot asked for and its name, where it said (#5656).
        add(ask, "wantKind", "string")?;
        add(ask, "wantName", "string")?;
        let Shape::Compound(Compound::Object(fields)) = ask else { return Err(mismatch().into()) };
        fields.0.to_mut().push(Field { name: "itemNames".into(), optional: true, shape: serde_json::from_value(serde_json::json!({"list": "string"}))? });
    }
    // Why some of the requests couldn't be read, so `asks` isn't all there is (none: it is).
    for name in [
        "GET kuvo/vault/asks", "GET kuvo/vault/asks/events",
        "GET kuvo/sessions/:id/asks", "GET kuvo/sessions/:id/asks/events",
        "GET kuvo/peer-session/:computer/:session/asks", "GET kuvo/peer-session/:computer/:session/asks/events",
    ] {
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        add(route.answers.get_mut(&200).ok_or_else(mismatch)?, "unreadable", "string")?;
    }
    Ok(())
}

fn extend_vault_cards(shape: &mut Shape) -> Result<(), Box<dyn Error>> {
    match shape {
        Shape::Compound(Compound::Object(fields)) => {
            if ["need", "choices", "note", "site"].iter().all(|name| fields.0.iter().any(|f| f.name == *name)) && !fields.0.iter().any(|f| f.name == "command") {
                fields.0.to_mut().push(Field { name: "command".into(), optional: true, shape: serde_json::from_value(serde_json::json!("string"))? });
                for (name, kind) in [("posted", "bool"), ("suggestedItem", "string"), ("suggestedTitle", "string")] {
                    fields.0.to_mut().push(Field { name: name.into(), optional: true, shape: serde_json::from_value(serde_json::json!(kind))? });
                }
                // Never send a different kind through addApiKey. Older apps would save it as a key.
                let form = serde_json::json!({"object": {
                    "name": "string", "title": "string", "placeholder": "string", "saveAs": "string",
                    "rename": "string", "done": "string", "storage": "string", "onlyHere": "bool",
                    "save": "string", "saveFailed": "string", "answerFailed": "string"
                }});
                fields.0.to_mut().push(Field {
                    name: "addApiKey".into(), optional: true, shape: serde_json::from_value(form.clone())?,
                });
                // (Apart from addItem, so an app from before it never draws Add and Allow for a request to save.)
                for name in ["addItem", "saveItem"] {
                    fields.0.to_mut().push(Field {
                        name: name.into(), optional: true,
                        shape: serde_json::from_value(serde_json::json!({"object": {
                            "form": form, "siteLabel?": "string", "usernameLabel?": "string",
                            "kind": {"oneOf": [
                                {"literal":"sign-in"}, {"literal":"ssh-key"}, {"literal":"file"},
                                {"literal":"note"}, {"literal":"api-key"}
                            ]}
                        }}))?,
                    });
                }
                fields.0.to_mut().push(Field {
                    name: "saveConflict".into(), optional: true,
                    shape: serde_json::from_value(save_conflict())?,
                });
            }
            for f in fields.0.to_mut() { if let Child::Owned(child) = &mut f.shape { extend_vault_cards(child)?; } }
        }
        Shape::Compound(Compound::List(Child::Owned(child)) | Compound::Map(Child::Owned(child))) => extend_vault_cards(child)?,
        Shape::Compound(Compound::OneOf(children)) => {
            for child in children.to_mut() { if let Some(child) = child.owned_mut() { extend_vault_cards(child)?; } }
        }
        _ => {}
    }
    Ok(())
}


// Settings page shapes contain form fields nested in both rows and list items.
fn extend_fields(shape: &mut Shape) -> Result<(), Box<dyn Error>> {
    match shape {
        Shape::Compound(Compound::Object(fields)) => {
            if fields.0.iter().any(|f| f.name == "shows") && fields.0.iter().any(|f| f.name == "placeholder") {
                fields.0.to_mut().push(Field { name: "checkSecret".into(), optional: true, shape: serde_json::from_value(serde_json::json!("bool"))? });
                // Where a kept value is shown (#5588): `reason`, what the system's check (Touch ID,
                // Windows Hello) says it's for; `local`, read from the box on the client's own
                // computer (its copy there), since this one sends values only to its own app.
                if let Some(Child::Owned(shows)) = fields.0.to_mut().iter_mut().find(|f| f.name == "shows").map(|f| &mut f.shape) {
                    add(shows, "reason", "string")?;
                    add(shows, "local", "bool")?;
                }
            }
            for f in fields.0.to_mut() { if let Child::Owned(child) = &mut f.shape { extend_fields(child)?; } }
        }
        Shape::Compound(Compound::List(Child::Owned(child)) | Compound::Map(Child::Owned(child))) => extend_fields(child)?,
        Shape::Compound(Compound::OneOf(children)) => {
            for child in children.to_mut() { if let Some(child) = child.owned_mut() { extend_fields(child)?; } }
        }
        _ => {}
    }
    Ok(())
}
