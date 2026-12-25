//! The built-in browser's settings, `browser` in the settings' database.
use http::StatusCode;
use kuvo_protocol::{
    JsonStatus, RouteSpec,
    routes::{
        delete_kuvo_browser_settings_never_host as remove, get_kuvo_browser_settings as get,
        patch_kuvo_browser_settings as patch, put_kuvo_browser_settings_never_host as add,
    },
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::settings_store::{self, BROWSER};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const ENGINES: [(&str, &str); 6] = [
    ("google", "Google"),
    ("duckDuckGo", "DuckDuckGo"),
    ("bing", "Bing"),
    ("brave", "Brave Search"),
    ("kagi", "Kagi"),
    ("ecosia", "Ecosia"),
];
const MAX_NEVER: usize = 1000;

/// A search engine's name, by its id.
pub(crate) fn engine_name(id: &str) -> Option<&'static str> {
    ENGINES.iter().find(|(engine, _)| *engine == id).map(|(_, name)| *name)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    search_engine: &'static str,
    search_engines: Vec<Engine>,
    offers_to_save: bool,
    never: Vec<String>,
}
#[derive(Serialize)]
struct Engine {
    id: &'static str,
    title: &'static str,
}

fn engine(value: &Value) -> Option<&'static str> {
    ENGINES
        .iter()
        .find(|(id, _)| value.as_str() == Some(id))
        .map(|(id, _)| *id)
}

/// As kept (nothing kept: nothing chosen); one that can't be read is an error, never "nothing chosen".
pub(crate) fn kept(home: &Path) -> std::io::Result<Map<String, Value>> {
    settings_store::read(home, BROWSER)
}

/// What's searched with, as chosen here.
pub(super) fn search_engine(home: &Path) -> Option<&'static str> {
    engine(kept(home).ok()?.get("searchEngine")?)
}

/// Takes choices made on another computer: each its name, its value (null: none) and what it
/// must still be here.
pub(crate) fn take(home: &Path, choices: &[(&str, &Value, &Value)]) -> std::io::Result<()> {
    settings_store::change(home, BROWSER, |kept| {
        for (name, value, was) in choices {
            if kept.get(*name).unwrap_or(&Value::Null) != *was {
                continue;
            }
            if value.is_null() {
                kept.shift_remove(*name);
            } else {
                kept.insert((*name).to_owned(), (*value).clone());
            }
        }
        Ok(())
    })
}

fn never(kept: &Map<String, Value>) -> Vec<String> {
    kept.get("never")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn settings(home: &Path) -> Settings {
    let kept = kept(home).unwrap_or_default();
    Settings {
        search_engine: kept
            .get("searchEngine")
            .and_then(engine)
            .unwrap_or("google"),
        search_engines: ENGINES
            .iter()
            .map(|&(id, title)| Engine { id, title })
            .collect(),
        offers_to_save: kept.get("offersToSave") != Some(&Value::Bool(false)),
        never: never(&kept),
    }
}

pub(super) fn offers_to_save(home: &Path, host: &str) -> bool {
    let Some(site) = site(host) else { return false };
    let settings = settings(home);
    let bare = url::Url::parse(host)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    settings.offers_to_save
        && !settings
            .never
            .iter()
            .any(|never| never == &site || bare.as_ref() == Some(never))
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message.into())
}
fn failed(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn site(value: &str) -> Option<String> {
    let mut host = value.trim().to_lowercase();
    if host.contains("://") {
        let url = url::Url::parse(&host).ok()?;
        host = url.host_str()?.to_owned();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
    }
    (!host.is_empty()
        && host.len() <= 260
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".:[-]".contains(&b)))
    .then_some(host)
}

/// Changes what's kept; nothing is where `change` refuses.
fn save(home: &Path, change: impl FnOnce(&mut Map<String, Value>) -> Result<(), Refusal>) -> Result<(), Refusal> {
    let mut refused = None;
    let saved = settings_store::change(home, BROWSER, |kept| change(kept).map_err(|why| {
        refused = Some(why);
        std::io::Error::other("refused")
    }));
    saved.map_err(|error| refused.unwrap_or_else(|| failed(error)))
}

fn change(home: &Path, given: Value) -> Result<(), Refusal> {
    let given = given
        .as_object()
        .ok_or_else(|| invalid("Send the settings to change, as an object."))?;
    if let Some(name) = given.keys().find(|name| {
        !["searchEngine", "offersToSave", "never"].contains(&name.as_str())
    }) {
        return Err(invalid(format!(
            "There's no browser setting {}.",
            json!(name)
        )));
    }
    if given
        .get("searchEngine")
        .is_some_and(|v| engine(v).is_none())
    {
        return Err(invalid(format!(
            "The search engine is one of {}.",
            ENGINES.map(|(id, _)| id).join(", ")
        )));
    }
    if given.get("offersToSave").is_some_and(|v| !v.is_boolean()) {
        return Err(invalid("offersToSave is true or false."));
    }
    let sites = if let Some(list) = given.get("never") {
        let list = list
            .as_array()
            .filter(|list| list.len() <= MAX_NEVER)
            .ok_or_else(|| invalid("never is a list of sites."))?;
        let mut sites = list
            .iter()
            .map(|v| v.as_str().and_then(site))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid("never is a list of sites, each a host (example.com)."))?;
        sites.sort();
        sites.dedup();
        Some(sites)
    } else {
        None
    };
    save(home, |kept| {
        for name in ["searchEngine", "offersToSave"] {
            if let Some(value) = given.get(name) {
                kept.insert(name.into(), value.clone());
            }
        }
        if let Some(sites) = sites {
            kept.insert("never".into(), json!(sites));
        }
        Ok(())
    })
}

pub(super) async fn never_save(home: &Path, site: String) -> Result<(), Refusal> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || save(&home, |kept| change_site(kept, &site, true))).await.map_err(failed)?
}

fn change_site(kept: &mut Map<String, Value>, name: &str, add: bool) -> Result<(), Refusal> {
    let mut sites = never(kept);
    let bad = || invalid("Name a site by its host (example.com).");
    let host = if !add && sites.iter().any(|v| v == name) {
        name.to_owned()
    } else {
        site(name).ok_or_else(bad)?
    };
    if add
        && (host.ends_with(':')
            || url::Url::parse(&format!("http://{host}"))
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .is_none())
    {
        return Err(bad());
    }
    if sites.contains(&host) == add {
        return Ok(());
    }
    if add {
        if sites.len() >= MAX_NEVER {
            return Err(invalid(format!(
                "No more than {MAX_NEVER} sites can be listed."
            )));
        }
        sites.push(host);
        sites.sort();
    } else {
        sites.retain(|v| v != &host);
    }
    kept.insert("never".into(), json!(sites));
    Ok(())
}

async fn edit<R>(
    home: PathBuf,
    change: impl FnOnce(&Path) -> Result<(), Refusal> + Send + 'static,
) -> Result<RouteReply<R>, Refusal>
where
    R: RouteSpec + JsonStatus<200>,
{
    let answer = tokio::task::spawn_blocking(move || {
        change(&home)?;
        Ok::<_, Refusal>(settings(&home))
    })
    .await
    .map_err(failed)??;
    Ok(RouteReply::json_as_kept::<200>(json!(answer)))
}

pub fn register(routes: &mut Registry, home: &Path) {
    let read = home.to_owned();
    routes.register::<get::Spec, _, _>(Access::Any, move |_| edit(read.clone(), |_| Ok(())));
    let write = home.to_owned();
    routes.register::<patch::Spec, _, _>(Access::Any, move |call| {
        let given = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
        edit(write.clone(), move |home| change(home, given))
    });
    let insert = home.to_owned();
    routes.register::<add::Spec, _, _>(Access::Any, move |call| {
        let host = call.param("host").unwrap_or_default().to_owned();
        edit(insert.clone(), move |home| {
            let host = decode(&host)?;
            save(home, |kept| change_site(kept, &host, true))
        })
    });
    let home = home.to_owned();
    routes.register::<remove::Spec, _, _>(Access::Any, move |call| {
        let host = call.param("host").unwrap_or_default().to_owned();
        edit(home.clone(), move |home| {
            let host = decode(&host)?;
            save(home, |kept| change_site(kept, &host, false))
        })
    });
}

fn decode(host: &str) -> Result<String, Refusal> {
    percent_encoding::percent_decode_str(host)
        .decode_utf8()
        .map(|v| v.into_owned())
        .map_err(|_| invalid("Name a site by its host (example.com)."))
}
