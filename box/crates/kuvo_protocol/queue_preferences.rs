//! Whether sessions work from the Work Queue (useWorkQueue): a setup-wide switch, on by default.
//! GET reads it; PATCH changes it and returns the saved choice. Both are local-app routes; tools
//! remain available when explicitly requested.

use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for method in ["GET", "PATCH"] {
        let shape = serde_json::json!({"object":{"useWorkQueue":"bool"}});
        let mut route = serde_json::json!({
            "route":format!("{method} kuvo/work-queue/preferences"),
            "feature":"work-queue.preferences",
            "answers":{"200":shape}
        });
        if method == "PATCH" {
            route["body"] = serde_json::json!({"object":{"useWorkQueue":"bool"}});
        }
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
