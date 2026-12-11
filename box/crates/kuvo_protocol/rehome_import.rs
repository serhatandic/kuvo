//! Add the 0.8 sign-in import receipts without changing the frozen export.
use super::{Answers, Child, Compound, Shape, shape};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in answers.routes.iter_mut().filter(|route| {
        matches!(
            route.route.as_str(),
            "GET kuvo/box/rehome" | "POST kuvo/box/rehome"
        )
    }) {
        for answer in route.answers.values_mut() {
            let Shape::Compound(Compound::Object(fields)) = answer else {
                return Err("The exported rehome answer has changed".into());
            };
            for (name, kind) in [("signInsWaiting", "number"), ("signInsDismissed", "bool")] {
                fields.0.to_mut().push(shape::Field {
                    name: name.into(),
                    optional: true,
                    shape: serde_json::from_value(serde_json::json!(kind))?,
                });
            }
            fields.0.to_mut().push(shape::Field {
                name: "signInsCard".into(), optional: true,
                shape: serde_json::from_value(serde_json::json!({"object":{
                    "state":"string","group":"string","title":"string","line":"string","busy?":"string",
                    "badge?":{"object":{"words":"string","tone":"string"}},
                    "actions?":{"list":{"object":{"id":"string","title":"string","confirm?":{"object":{"title":"string","body":"string","button":"string"}},"details?":{"object":{"title":"string","line":"string","button":"string"}}}}}
                }}))?,
            });
            let sign_ins = fields
                .0
                .to_mut()
                .iter_mut()
                .find(|field| field.name == "signIns")
                .ok_or("The exported rehome signIns field has changed")?;
            let Child::Owned(inner) = &mut sign_ins.shape else {
                return Err("Expected an owned shape".into());
            };
            // COMPAT(2027-03-11): Preserve the nullable compatibility receipt and its old fields.
            // Goes when all supported peers, clients and rollback releases use the replacement.
            let Shape::Compound(Compound::OneOf(variants)) = inner.as_mut() else {
                return Err("Expected a nullable signIns receipt".into());
            };
            let fields = variants
                .to_mut()
                .iter_mut()
                .find_map(|variant| match variant.owned_mut()? {
                    Shape::Compound(Compound::Object(fields)) => Some(fields),
                    _ => None,
                })
                .ok_or("Expected a signIns receipt object")?;
            for (name, value) in [
                ("total", serde_json::json!("number")),
                ("processed", serde_json::json!("number")),
                ("failure", serde_json::json!({"literal":"denied"})),
                (
                    "skipped",
                    serde_json::json!({"list":{"object":{"site":"string","username?":"string","why":"string"}}}),
                ),
            ] {
                fields.0.to_mut().push(shape::Field {
                    name: name.into(),
                    optional: true,
                    shape: serde_json::from_value(value)?,
                });
            }
        }
        if route.route.starts_with("POST") {
            route.body = Some(serde_json::from_value(serde_json::json!({"oneOf":[
                {"label":"Object","shape":{"object":{"signIns":{"literal":true}}}},
                {"label":"Object2","shape":{"object":{"signInsDismissed":"bool"}}}
            ]}))?);
        }
    }
    Ok(())
}
