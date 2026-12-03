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
    Ok(())
}
