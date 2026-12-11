//! Setup-wide bell acknowledgement and dismissal. The old updater DELETE only marks seen.
use super::{Answers, Route, shape};
use shape::{Compound, Shape};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=bell-notices-shapes.json");
    answers
        .routes
        .extend(serde_json::from_str::<Vec<Route>>(include_str!(
            "bell-notices-shapes.json"
        ))?);
    // The merged notice route remains readable by older clients; they ignore these
    // additive counts. The frozen TypeScript reference does not supply them.
    let route = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "GET kuvo/setup/notices/events")
        .ok_or("The merged notices route is missing")?;
    let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200) else {
        return Err("The merged notices answer is no longer an object".into());
    };
    // `clearable`: how many rows Clear All takes away (an ask, and an update still at work, stay).
    for name in ["bellCount", "unseenCount", "clearable"] {
        fields.0.to_mut().push(shape::Field {
            name: name.into(),
            optional: true,
            shape: serde_json::from_str(r#""number""#)?,
        });
    }
    // The bell's own rows, newest first, each worded by the box (#5619): a client lists them as
    // given, apart from the system-notification rows in `notices`. Older clients ignore it.
    println!("cargo:rerun-if-changed=bell-rows-shape.json");
    fields.0.to_mut().push(shape::Field {
        name: "bell".into(),
        optional: true,
        shape: serde_json::from_str(include_str!("bell-rows-shape.json"))?,
    });
    // Update All, where two or more updates can be started: its row's words, its button's, and
    // the rows it starts, each as if its own Update were clicked.
    fields.0.to_mut().push(shape::Field {
        name: "updateAll".into(),
        optional: true,
        shape: serde_json::from_str(r#"{ "object": { "title": "string", "detail": "string", "button": "string", "ids": { "list": "string" } } }"#)?,
    });
    Ok(())
}
