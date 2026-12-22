//! Additional setup-wide update presentation from the Rust resident, and how each computer stands
//! in words: what a client draws of Computers as it is (`kuvo_peers`' `computer_words`).
use super::{Answers, Child, Compound, Shape, reply_fields::add, shape::Field};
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
            // Where it stands, said once, and what's said under it: none where there's nothing to say.
            ("title", serde_json::json!("string")),
            ("words", serde_json::json!("string")),
            // The computers that say they're downloading, preparing or switching now, empty where
            // none is. A box without it calls one that's only behind updating too.
            ("updating", serde_json::json!({"list":{"object":{"key":"string","name":"string"}}})),
        ] {
            fields.0.to_mut().push(Field {
                name: name.into(),
                optional: true,
                shape: serde_json::from_value(shape)?,
            });
        }
        let answer = route.answers.get_mut(&200).ok_or_else(mismatch)?;
        // (Computers still joining are listed in the same shape.)
        for list in ["computers", "joining"] {
            // At its row's right. `tone`: `quiet` (no words), `busy`, `away` or `plain`; one a newer
            // box adds is drawn as `plain`.
            add(answer, &[list, "*"], "status", r#"{"object":{"tone":"string","words?":"string"}}"#)?;
            // When it last looked for an update (Unix ms), where its `behindReasons` says how long ago.
            add(answer, &[list, "*"], "updateChecked", r#""number""#)?;
            // Under its name.
            add(answer, &[list, "*"], "line", r#""string""#)?;
            // Where its `compatibility` is `behind` or `held`.
            add(answer, &[list, "*"], "compatibilityNotice", r#"{"object":{"title":"string","detail":"string"}}"#)?;
            // Where it can be made the main computer now (`POST kuvo/setup/handover`).
            add(answer, &[list, "*"], "makeMain", r#"{"object":{"label":"string"}}"#)?;
        }
    }
    Ok(())
}
