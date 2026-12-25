//! A conversation's queue as a test wants it saved, or reads it: with `waiting`, each message with
//! what goes to its agent under `message`.

use std::path::Path;

use serde_json::{Value, json};

use crate::{messages::{Messages, line::{self, Message, Of, State}}, sqlite::Error};

fn apart<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| scope.spawn(run).join().expect("the queue is there"))
}

/// Only a row's ID and `text` are needed: the rest is made up.
pub fn save(home: &Path, session: &str, mut queue: Value) {
    let fields = queue.as_object_mut().expect("a queue");
    let waiting = fields.shift_remove("waiting").unwrap_or_default();
    let messages = waiting.as_array().into_iter().flatten().map(|row| {
        let mut shown = json!({ "files": [], "at": crate::now_ms() });
        shown.as_object_mut().expect("a row").extend(row.as_object().expect("a row").clone());
        let made = json!({ "id": row["id"], "text": row["text"], "delivery": "queue" });
        let message = shown.as_object_mut().and_then(|shown| shown.shift_remove("message")).unwrap_or(made);
        let id = row["id"].as_str().expect("an ID").to_owned();
        Message { id, state: State::Kept, input: json!({ "shown": shown, "message": message }).to_string() }
    }).collect::<Vec<_>>();
    let (home, session, queue) = (home.to_owned(), session.to_owned(), queue.to_string());
    apart(|| Messages::of(&home).change_blocking(move |db| {
        line::set_messages(db, Of::Queue, &session, &messages, &[])?;
        line::set_whole(db, Of::Queue, &session, Some(&queue))
    })).expect("it's saved");
}

/// Null where nothing is kept of it.
pub fn saved(home: &Path, session: &str) -> Value {
    let (home, session) = (home.to_owned(), session.to_owned());
    apart(|| Messages::of(&home).read_blocking(move |db| {
        let Some(whole) = line::whole(db, Of::Queue, &session)? else { return Ok(Value::Null) };
        let read = |json: &str| serde_json::from_str::<Value>(json).map_err(|error| Error::from(std::io::Error::other(error)));
        let mut queue = read(&whole)?;
        queue["waiting"] = line::messages(db, Of::Queue, &session)?.iter().map(|message| {
            let mut kept = read(&message.input)?;
            let mut shown = kept["shown"].take();
            shown["message"] = kept["message"].take();
            Ok(shown)
        }).collect::<Result<_, Error>>()?;
        Ok(queue)
    })).expect("it's read")
}
