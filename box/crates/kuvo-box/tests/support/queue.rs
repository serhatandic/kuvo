//! A home's Work Queue as a test puts it there, or finds it.
use std::path::Path;

#[allow(unused_imports)]
pub use kuvo_store::work_queue::{COPY, OWN, state};
use kuvo_store::work_queue::{Database, Error, FILE, Tables, read};
use serde_json::Value;

fn write(home: &Path, change: impl Fn(&Tables<'_>) -> Result<(), Error>) {
    Database::of(home).write(change).unwrap();
}

/// `items` (a JSON array) become `owner`'s, in `place`: this computer's own, or its copy of the main's.
pub fn put_items(home: &Path, place: &str, owner: &str, items: &Value) {
    write(home, |tables| items.as_array().unwrap().iter().try_for_each(|item| tables.put_item(place, owner, item.as_object().unwrap())));
}

#[allow(dead_code)]
pub fn remove_item(home: &Path, place: &str, id: &str) {
    write(home, |tables| tables.remove_item(place, id));
}

/// As it was last saved. (A box makes its database as it starts, which can keep a reader out for
/// longer than one read waits, on a slow disk.)
#[allow(dead_code)]
fn saved<T>(home: &Path, look: impl Fn(&Tables<'_>) -> Result<T, Error>) -> Option<T> {
    for _ in 0..5 {
        match read(home, &look) {
            Err(error) if error.busy() => {}
            seen => return seen.unwrap(),
        }
    }
    read(home, &look).unwrap()
}

#[allow(dead_code)]
pub fn item(home: &Path, place: &str, id: &str) -> Option<Value> {
    saved(home, |tables| tables.items(place))?.into_iter().map(|item| item.json).find(|item| item["id"] == id)
}

#[allow(dead_code)]
pub fn state(home: &Path, name: &str) -> Value {
    saved(home, |tables| tables.state(name)).flatten().unwrap_or_default()
}

#[allow(dead_code)]
pub fn put_state(home: &Path, name: &str, value: &Value) {
    write(home, |tables| tables.put_state(name, value));
}

/// Nothing else can change the queue until this is dropped.
pub struct Held(#[allow(dead_code)] rusqlite::Connection);

pub fn hold(home: &Path) -> Held {
    let held = rusqlite::Connection::open(home.join(FILE)).unwrap();
    held.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    held.execute_batch("BEGIN IMMEDIATE").unwrap();
    Held(held)
}
