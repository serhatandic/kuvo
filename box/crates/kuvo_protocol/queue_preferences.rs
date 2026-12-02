//! Work Queue preferences. The app mirrors its per-computer rail visibility here;
//! useWorkQueue is a setup-wide switch (on by default). GET reads both; PATCH
//! takes either or both boolean fields and returns the saved choices.
//! Both are local-app routes; tools remain available when explicitly requested.

use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for method in ["GET", "PATCH"] {
        let shape = serde_json::json!({"object":{"visible":"bool","useWorkQueue":"bool"}});
        let mut route = serde_json::json!({
            "route":format!("{method} kuvo/work-queue/preferences"),
            "feature":"work-queue.preferences",
            "answers":{"200":shape}
        });
        if method == "PATCH" {
            route["body"] = serde_json::json!({"object":{"visible?":"bool","useWorkQueue?":"bool"}});
        }
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
