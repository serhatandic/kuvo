//! The Rust owner supplies these additive facts; the TypeScript export stays frozen.
use super::{
    Answers,
    shape::{Child, Compound, Field, Fields, Shape},
};
use std::error::Error;

fn object(shape: &mut Shape) -> Option<&mut Vec<Field>> {
    let Shape::Compound(Compound::Object(fields)) = shape else {
        return None;
    };
    Some(fields.0.to_mut())
}

fn child<'a>(fields: &'a mut [Field], name: &str) -> Option<&'a mut Shape> {
    let Child::Owned(shape) = &mut fields.iter_mut().find(|field| field.name == name)?.shape else {
        return None;
    };
    Some(shape.as_mut())
}

#[derive(serde::Deserialize)]
struct Extensions {
    pull: Fields,
    checks: Fields,
}

fn extend_pull(shape: &mut Shape, extensions: &Extensions) -> Option<()> {
    let fields = object(shape)?;
    fields.extend_from_slice(&extensions.pull.0);
    let checks = object(child(fields, "checks")?)?;
    checks.extend_from_slice(&extensions.checks.0);
    Some(())
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let extensions: Extensions = serde_json::from_str(include_str!("session-prs-shape.json"))?;
    let mismatch = || "The exported session pull shape has changed";
    for name in [
        "GET kuvo/sessions/list",
        "GET kuvo/sessions/list/events",
        "GET kuvo/setup/sessions/list/events",
        "GET kuvo/setup/sessions/events",
    ] {
        let route = answers
            .routes
            .iter_mut()
            .find(|route| route.route == name)
            .ok_or_else(mismatch)?;
        let answer = route.answers.get_mut(&200).ok_or_else(mismatch)?;
        let sessions =
            child(object(answer).ok_or_else(mismatch)?, "sessions").ok_or_else(mismatch)?;
        let row = match sessions {
            Shape::Compound(Compound::Map(Child::Owned(row))) => row.as_mut(),
            Shape::Compound(Compound::List(Child::Owned(row))) => {
                child(object(row).ok_or_else(mismatch)?, "facts").ok_or_else(mismatch)?
            }
            _ => return Err(mismatch().into()),
        };
        let pull = child(object(row).ok_or_else(mismatch)?, "pull").ok_or_else(mismatch)?;
        extend_pull(pull, &extensions).ok_or_else(mismatch)?;
    }
    // Session detail and peer detail remain open-ended agent response shapes.
    Ok(())
}
