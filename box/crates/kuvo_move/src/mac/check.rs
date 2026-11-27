use super::{database, engine, invalid};
use crate::{Error, metadata};
use kuvo_store::{files, sqlite};
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use std::{collections::HashSet, path::Path, time::Duration};
use url::Url;

#[derive(Deserialize)]
struct SessionPage {
    data: Vec<Entry>,
    cursor: Option<Cursor>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
}

#[derive(Deserialize)]
struct Cursor {
    next: Option<String>,
}

/// What the move left out of the staged database so the pinned engine reads all the rest: the
/// sessions it can't read, by name, and how many messages went with them.
#[derive(Debug, Default)]
pub(super) struct LeftOut {
    pub sessions: Vec<String>,
    pub messages: u64,
}

/// Checks that the pinned engine lists every staged session and finds a sample where it was.
/// Sessions it can't read even one by one (damaged in a way the move can't mend) are left out of
/// the copy and the rest checked again, so the same damage doesn't fail every try.
pub(super) fn validate(engine: &Path, data: &Path, scratch: &Path) -> Result<LeftOut, Error> {
    let database = data.join("opencode/opencode.db");
    let unreadable = match check_once(engine, &database, scratch)? {
        Checked::Whole => return Ok(LeftOut::default()),
        Checked::Unreadable(ids) => ids,
    };
    let (sessions, messages) = database::leave_out(&database, &unreadable)?;
    match check_once(engine, &database, scratch)? {
        Checked::Whole => Ok(LeftOut { sessions, messages }),
        Checked::Unreadable(_) => Err(invalid(
            "The staged engine still couldn't read every session once the unreadable ones were left out.",
        )),
    }
}

enum Checked {
    Whole,
    /// The engine couldn't list them all, and these it can't read alone either; it reads at least
    /// one other.
    Unreadable(Vec<String>),
}

fn check_once(engine: &Path, database: &Path, scratch: &Path) -> Result<Checked, Error> {
    if metadata(database)?.is_none() {
        return Ok(Checked::Whole);
    }
    let (ids, sample) = {
        let db = sqlite::open_index(database, Duration::from_secs(3))?;
        if engine::schema(&db)?.is_none() {
            return Ok(Checked::Whole);
        }
        let ids = db
            .prepare("SELECT id FROM session_v2")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Ok(Checked::Whole);
        }
        let sample = db
            .prepare("SELECT id, directory FROM session_v2 ORDER BY time_updated DESC, id LIMIT 25")?
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(String, String)>, _>>()?;
        (ids, sample)
    };
    files::remove_tree_synced(scratch)?;
    let clone = scratch.join("data");
    files::clone_mac_entry(database, &clone.join("opencode/opencode.db"), true)?;
    engine::with_engine(engine, &clone, &scratch.join("check"), |url, password| {
        let engine = Staged::new(url, password)?;
        let Err(error) = engine.compare(ids.len(), &sample) else {
            return Ok(Checked::Whole);
        };
        let unreadable = engine.unreadable(&ids)?;
        if unreadable.is_empty() || unreadable.len() == ids.len() {
            return Err(error);
        }
        eprintln!(
            "The staged engine can't read {} of {} sessions ({error}).",
            unreadable.len(),
            ids.len()
        );
        Ok(Checked::Unreadable(unreadable))
    })
}

/// The pinned engine, started on the check's copy.
struct Staged<'a> {
    client: Client,
    base: Url,
    password: &'a str,
}

impl<'a> Staged<'a> {
    fn new(base: Url, password: &'a str) -> Result<Self, Error> {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(io_error)?;
        Ok(Self {
            client,
            base,
            password,
        })
    }

    fn get(&self, url: Url) -> Result<Response, Error> {
        self.client
            .get(url)
            .basic_auth("opencode", Some(self.password))
            .send()
            .map_err(io_error)
    }

    fn session(&self, id: &str) -> Result<Url, Error> {
        let mut url = self.base.join("/api/session").map_err(io_error)?;
        url.path_segments_mut()
            .map_err(|_| invalid("The staged engine has an invalid address."))?
            .push(id);
        Ok(url)
    }

    /// The sessions the engine refuses when asked for each alone. An engine that can't be reached
    /// is an error, never every session unreadable.
    fn unreadable(&self, ids: &[String]) -> Result<Vec<String>, Error> {
        let mut unreadable = Vec::new();
        for id in ids {
            if !self.get(self.session(id)?)?.status().is_success() {
                unreadable.push(id.clone());
            }
        }
        Ok(unreadable)
    }

    fn compare(&self, count: usize, sample: &[(String, String)]) -> Result<(), Error> {
        let get = |url| {
            self.get(url)?
                .error_for_status()
                .map_err(io_error)
        };
        let mut listed = HashSet::new();
        for archived in [false, true] {
            let mut cursors = HashSet::new();
            let mut next: Option<String> = None;
            loop {
                let mut url = self.base.join("/api/session").map_err(io_error)?;
                url.query_pairs_mut()
                    .append_pair("limit", "200")
                    .append_pair("order", "desc");
                if archived {
                    url.query_pairs_mut().append_pair("archived", "true");
                }
                if let Some(cursor) = next.take() {
                    url.query_pairs_mut().append_pair("cursor", &cursor);
                }
                let page: SessionPage = get(url)?.json().map_err(io_error)?;
                if page.data.is_empty() {
                    break;
                }
                listed.extend(page.data.into_iter().map(|row| row.id));
                next = page
                    .cursor
                    .and_then(|cursor| cursor.next)
                    .filter(|cursor| !cursor.is_empty());
                let Some(cursor) = &next else {
                    break;
                };
                if !cursors.insert(cursor.clone()) || cursors.len() >= 100_000 {
                    return Err(invalid(
                        "The staged engine did not finish listing sessions.",
                    ));
                }
            }
        }
        if listed.len() != count {
            return Err(invalid(&format!(
                "The staged engine lists {} sessions instead of {count}.",
                listed.len()
            )));
        }
        for (id, directory) in sample {
            let reply: serde_json::Value = get(self.session(id)?)?.json().map_err(io_error)?;
            let found = reply
                .get("data")
                .unwrap_or(&reply)
                .get("location")
                .and_then(|value| value.get("directory"))
                .and_then(serde_json::Value::as_str);
            if found != Some(directory) {
                return Err(invalid(
                    "The staged engine reported a different session directory.",
                ));
            }
        }
        Ok(())
    }
}

fn io_error(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    std::io::Error::other(error).into()
}
