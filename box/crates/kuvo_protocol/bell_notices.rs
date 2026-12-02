//! Setup-wide bell acknowledgement and dismissal. The old updater DELETE only marks seen.
use super::{Answers, Route};
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=bell-notices-shapes.json");
    answers
        .routes
        .extend(serde_json::from_str::<Vec<Route>>(include_str!(
            "bell-notices-shapes.json"
        ))?);
    Ok(())
}
