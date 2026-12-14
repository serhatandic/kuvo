//! Only offer a form when every field and constraint can be checked here.
//! The agent's older, display-only fields lose the distinction between text and numbers.
use super::Form;
pub(super) use kuvo_protocol::elicitation::Elicitation;
use serde_json::{Value, json};

pub(super) fn card(form: &Form, title: &str) -> Option<(Value, Elicitation)> {
    let meta = &form.metadata;
    if form.fields.iter().any(|f| f.hidden || !f.when.is_empty()) {
        return None;
    }
    let request = Elicitation::from_metadata(meta.as_object()?)?;
    let mut card = json!(request);
    card["kind"] = json!("elicitation");
    card["server"] = json!(meta["server"].as_str()?);
    card["title"] = json!(title);
    card["message"] = json!(form.describe());
    card["dismiss"] = json!(true);
    Some((card, request))
}
