//! Per-computer Work Queue preference. The app mirrors its rail visibility here,
//! so agents working without a connected app receive the same choice.
//! GET reads it; PATCH takes {"visible":bool} and returns the saved choice.
//! Both are local-app routes. No queue data or access is affected.

use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for method in ["GET", "PATCH"] {
        let shape = serde_json::json!({"object":{"visible":"bool"}});
        let mut route = serde_json::json!({
            "route":format!("{method} kuvo/work-queue/preferences"),
            "feature":"work-queue.preferences",
            "answers":{"200":shape}
        });
        if method == "PATCH" {
            route["body"] = shape;
        }
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
