//! Additional setup-wide update presentation from the Rust resident.
use super::{Answers, Child, Compound, Shape, shape::Field};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for name in ["GET kuvo/computers", "GET kuvo/computers/events"] {
        let mismatch = || "The exported Computers setup update shape has changed";
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else {
            return Err(mismatch().into());
        };
        let Some(Field { shape: Child::Owned(summary), .. }) = fields.0.to_mut().iter_mut().find(|f| f.name == "setupUpdate") else {
            return Err(mismatch().into());
        };
        let Shape::Compound(Compound::Object(fields)) = summary.as_mut() else {
            return Err(mismatch().into());
        };
        for (name, shape) in [
            ("reason", serde_json::json!("string")),
            ("behindReasons", serde_json::json!({"map":"string"})),
        ] {
            fields.0.to_mut().push(Field {
                name: name.into(),
                optional: true,
                shape: serde_json::from_value(shape)?,
            });
        }
    }
    Ok(())
}
