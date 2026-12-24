//! Reading what a later Kuvo says. Every computer updates by itself and an app stays open, so an
//! answer can have fields and words this version doesn't know. They cost what they're in, never the
//! whole answer: it's read as it is, and only if that fails, fitted to the shape this version knows
//! and read again. What's accepted as a request stays strict: that never comes here.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

use serde::de::{DeserializeOwned, Deserializer, Error as _};
use serde::Deserialize;
use serde_json::{Error, Value};

use crate::check::{answer_shape, fit_later, route};
use crate::shape::{Child, Compound, Shape};

/// A type of the route schema, with the shape it was made from.
pub trait Shaped {
    const SHAPE: &'static Shape;
}

impl<T: Shaped> Shaped for Vec<T> {
    const SHAPE: &'static Shape = &Shape::Compound(Compound::List(Child::Static(T::SHAPE)));
}

/// A route's answer, or a line of what it streams, read as `T`.
pub fn answer<T: DeserializeOwned>(method: &str, path: &str, status: u16, said: &Value) -> Result<T, Error> {
    T::deserialize(said).or_else(|error| {
        let shape = answer_shape(method, path, status, "application/json", false).ok().flatten();
        let (Some(shape), Some(route)) = (shape, route(method, path)) else { return Err(error) };
        fitted(shape, &format!("{} {}", route.method, route.path), said).ok_or(error)
    })
}

/// The same from the answer's bytes.
pub fn answer_bytes<T: DeserializeOwned>(method: &str, path: &str, status: u16, said: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(said).or_else(|error| {
        let Ok(said) = serde_json::from_slice(said) else { return Err(error) };
        answer(method, path, status, &said).map_err(|_| error)
    })
}

/// What another computer told, read as a type of the route schema.
pub fn told<T: Shaped + DeserializeOwned>(said: &Value) -> Result<T, Error> {
    T::deserialize(said).or_else(|error| fitted(T::SHAPE, name::<T>(), said).ok_or(error))
}

/// [`told`], for a field: `#[serde(deserialize_with = "kuvo_protocol::later::field")]`.
pub fn field<'de, T: Shaped + DeserializeOwned, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    told(&Value::deserialize(from)?).map_err(D::Error::custom)
}

/// A field that holds rows (a list, a map, or neither yet), each read by itself: one that can't be
/// read is left out, and the others stay.
pub fn rows<'de, R: Rows, D: Deserializer<'de>>(from: D) -> Result<R, D::Error> {
    R::read(Value::deserialize(from)?).map_err(D::Error::custom)
}

/// A part that can be missing: one that can't be read is, whatever else is said.
pub fn part<'de, T: Default + DeserializeOwned, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    Ok(row(Value::deserialize(from)?).unwrap_or_default())
}

pub trait Rows: Sized {
    fn read(said: Value) -> Result<Self, Error>;
}

impl<T: DeserializeOwned> Rows for Vec<T> {
    fn read(said: Value) -> Result<Self, Error> {
        read_rows(Vec::<Value>::deserialize(said)?.into_iter().map(|said| ((), said)), |((), row)| row)
    }
}

impl<T: DeserializeOwned> Rows for BTreeMap<String, T> {
    fn read(said: Value) -> Result<Self, Error> {
        read_rows(BTreeMap::<String, Value>::deserialize(said)?.into_iter(), |named| named)
    }
}

impl<R: Rows> Rows for Option<R> {
    fn read(said: Value) -> Result<Self, Error> {
        if said.is_null() { Ok(None) } else { R::read(said).map(Some) }
    }
}

fn read_rows<K, T: DeserializeOwned, R, C: FromIterator<R>>(said: impl Iterator<Item = (K, Value)>, made: impl Fn((K, T)) -> R) -> Result<C, Error> {
    let (mut read, mut lacking) = (Vec::new(), None);
    for (key, said) in said {
        match row(said) {
            Ok(row) => read.push(made((key, row))),
            Err(error) => lacking = lacking.or(Some(error).filter(|error| error.to_string().starts_with(MISSING))),
        }
    }
    // (As `Lacking`: all of them from before something was said, not from later.)
    match lacking {
        Some(error) if read.is_empty() => Err(error),
        _ => Ok(read.into_iter().collect()),
    }
}

/// How serde says a field isn't there.
const MISSING: &str = "missing field";

fn row<T: DeserializeOwned>(said: Value) -> Result<T, Error> {
    T::deserialize(said).inspect_err(|_| {
        PARTLY.set(true);
        say_once(format!("a {}", name::<T>()));
    })
}

/// `read`, and whether what it read held something this version doesn't know.
pub fn partly<R>(read: impl FnOnce() -> R) -> (R, bool) {
    let before = PARTLY.replace(false);
    let read = read();
    (read, PARTLY.replace(before))
}

thread_local! {
    static PARTLY: Cell<bool> = const { Cell::new(false) };
}

fn fitted<T: DeserializeOwned>(shape: &Shape, of: &str, said: &Value) -> Option<T> {
    let mut known = said.clone();
    let left = fit_later(shape, &mut known).ok()?;
    let read = T::deserialize(known).ok()?;
    PARTLY.set(true);
    for left in left {
        say_once(format!("{of}: {left}"));
    }
    Some(read)
}

fn name<T>() -> &'static str {
    let name = std::any::type_name::<T>();
    name.rsplit("::").next().unwrap_or(name).trim_end_matches('>')
}

/// Notes an answer nothing could be read of: why, as far as it says nothing of what was answered.
pub fn unreadable(method: &str, path: &str, why: &Error) {
    let of = route(method, path).map_or("an answer of no route", |route| route.path);
    none_of(&format!("{method} {of}"), why);
}

/// Mail between computers, taken as its types read it: nothing it asks for is guessed at. None: this
/// version can't read it, which is noted, and nothing of it happens. What a newer computer asks for
/// that way isn't lost: it keeps it and sends it again until it's answered or no longer wanted, so
/// it's read once this computer is updated. (Views aren't kept: they're asked for anew.)
pub fn mail<T: DeserializeOwned>(of: &str, said: Value) -> Option<T> {
    let kind = said["body"]["kind"].as_str().unwrap_or_default();
    // (A word of what it said, so only where it's one.)
    let known = !kind.is_empty() && kind.len() <= 32 && kind.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let of = format!("{of} ({})", if known { kind } else { "of no kind" });
    T::deserialize(said).inspect_err(|why| none_of(&of, why)).ok()
}

fn none_of(of: &str, why: &Error) {
    let why = why.to_string();
    let why = if why.starts_with(MISSING) { why.as_str() } else { "in a form it doesn't know" };
    say_once(format!("{of}: all of it, {why}"));
}

static LOG: OnceLock<fn(&str)> = OnceLock::new();

/// Where what was left out is noted, for a program with a log of its own (else stderr).
pub fn log_to(log: fn(&str)) {
    let _ = LOG.set(log);
}

/// Each kind once: a list is read again with every change.
fn say_once(left: String) {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !said.contains(&left) {
        let line = format!("Left out what this version of Kuvo can't read: {left}");
        match LOG.get() {
            Some(log) => log(&line),
            None => eprintln!("{line}"),
        }
        said.insert(left);
    }
}
