//! The activity card's sections: which ones the card over a conversation shows, a switch a section. Kept with the setup's display settings, so every computer in the
//! setup (and every app reading any of them) shows the same card.
use kuvo_protocol::settings_pages::activity::{self, PREFIX};
use kuvo_server::Refusal;
use serde_json::{Value, json};

/// The page's group: one switch a section, as kept (a section never chosen: its default).
pub(super) fn rows(usage: &crate::usage::settings::Service) -> Value {
    let kept = usage.activity_card();
    let mut card = activity::group(|id| kept.get(id).and_then(Value::as_bool));
    for each in card["rows"].as_array_mut().into_iter().flatten() {
        *each = super::kit::row(std::mem::take(each));
    }
    card
}

/// Keeps a section's switch (the value is already checked to be true or false), with the others
/// as they're kept.
pub(super) async fn change(usage: &crate::usage::settings::Service, row: &Value, shown: bool) -> Result<(), Refusal> {
    let Some(id) = row["id"].as_str().and_then(|id| id.strip_prefix(PREFIX)) else {
        return Err(super::bad("That isn't something to change."));
    };
    let mut chosen = usage.activity_card();
    chosen.insert(id.to_owned(), json!(shown));
    usage.set_activity_card(chosen).await
}
