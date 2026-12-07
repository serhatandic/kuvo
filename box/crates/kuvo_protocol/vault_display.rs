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

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported vault display shape has changed";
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
