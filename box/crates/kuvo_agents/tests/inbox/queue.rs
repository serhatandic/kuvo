use kuvo_store::messages::{Messages, line::{self, Of}};
use serde_json::Value;
use std::path::Path;

/// What the box saved of `id`'s queue, as the agents' line reads it.
pub async fn save(home: &Path, id: &str, queue: Value) {
    let (id, queue) = (id.to_owned(), (!queue.is_null()).then(|| queue.to_string()));
    Messages::of(home).change(move |db| line::set_whole(db, Of::Queue, &id, queue.as_deref())).await.unwrap();
}
