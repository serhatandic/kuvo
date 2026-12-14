//! Rust-only SSH metadata and validation, leaving the TypeScript route export frozen.
use super::{Answers, Route, shape::{Child, Compound, Fields, Shape}};
use std::error::Error;

fn descend<'a>(shape: &'a mut Shape, field: &str) -> Option<&'a mut Shape> {
    let Shape::Compound(Compound::Object(fields)) = shape else { return None };
    let field = fields.0.to_mut().iter_mut().find(|f| f.name == field)?;
    let Child::Owned(child) = &mut field.shape else { return None };
    Some(child)
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported vault item shape has changed";
    let metadata: Fields = serde_json::from_value(serde_json::json!({
        "sshKeyType?": "string", "sshKeyBits?": "number", "sshFingerprint?": "string",
        // (A file's size in bytes, #5655: not SSH, but the same item shape.)
        "fileSize?": "number",
        "integrationOnly?": "bool",
        "integrations?": {"list":{"object":{"id":"string","title":"string","url":"string"}}}
    }))?;
    for name in ["GET kuvo/vault", "POST kuvo/vault/items", "PATCH kuvo/vault/items/:id"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name).ok_or_else(mismatch)?;
        let answer = route.answers.get_mut(&200).ok_or_else(mismatch)?;
        let item = if name == "GET kuvo/vault" {
            let Shape::Compound(Compound::List(Child::Owned(item))) =
                descend(answer, "items").ok_or_else(mismatch)? else { return Err(mismatch().into()) };
            item.as_mut()
        } else {
            descend(answer, "item").ok_or_else(mismatch)?
        };
        let Shape::Compound(Compound::Object(fields)) = item else { return Err(mismatch().into()) };
        fields.0.to_mut().extend(metadata.0.iter().cloned());
    }
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "POST kuvo/vault/ssh-key/check",
        "feature": "vault.ssh-key-check",
        "body": {"object": {"privateKey": "string"}},
        "answers": {
            "200": {"object": {"sshKeyType": "string", "sshKeyBits": "number", "sshFingerprint": "string"}},
            "400": {"object": {"message": "string"}},
            "403": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
