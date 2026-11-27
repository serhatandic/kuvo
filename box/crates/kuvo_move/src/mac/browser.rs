//! The earlier app's panel browser history (`Browser/history.json`), taken into the browser's
//! own once (`browser/app-data-read` says so), as a box with an app of its own took it in.
use crate::{Disk, Error, metadata};
use kuvo_store::files;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// Seconds from 1970 to 2001, which the app's dates count from.
const FROM_2001: f64 = 978_307_200.0;
/// As many sites as the browser keeps.
const LIMIT: usize = 300;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppSite {
    host: String,
    url: String,
    title: String,
    visits: f64,
    last_visit: f64,
}

pub(super) fn take(source: &Path, staging: &Disk) -> Result<(), Error> {
    let mark = staging.path("browser/app-data-read")?;
    if metadata(&mark)?.is_some() {
        return Ok(());
    }
    let mut sites = files::read(&staging.path("browser/history.json")?)?
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|kept| kept.get("sites").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let taken = app_sites(source)?;
    // (None: the browser notes that itself as it first starts.)
    if taken.is_empty() {
        return Ok(());
    }
    for each in &taken {
        match sites.iter_mut().find(|site| site["host"] == each["host"]) {
            None => sites.push(each.clone()),
            Some(found) => {
                let number = |site: &Value, key: &str| site[key].as_f64().unwrap_or(0.0);
                found["visits"] = whole(number(found, "visits") + number(each, "visits"));
                found["lastVisit"] = whole(number(found, "lastVisit").max(number(each, "lastVisit")));
                if found["title"].as_str().is_none_or(str::is_empty) {
                    found["url"] = each["url"].clone();
                    found["title"] = each["title"].clone();
                }
            }
        }
    }
    newest(&mut sites);
    files::create_private_dirs(&staging.path("browser")?)?;
    files::write_secret(
        &staging.path("browser/history.json")?,
        &serde_json::to_vec(&json!({ "sites": sites })).map_err(std::io::Error::other)?,
    )?;
    let took = json!({
        "at": super::publication::now(),
        "from": source.to_string_lossy(),
        "sites": taken.len(),
    });
    files::write_secret(&mark, took.to_string().as_bytes())?;
    Ok(())
}

/// The app's sites, as the browser keeps them: dates in milliseconds, whole numbers.
fn app_sites(source: &Path) -> Result<Vec<Value>, Error> {
    let Some(bytes) = files::read(&source.join("Browser/history.json"))? else {
        return Ok(Vec::new());
    };
    let listed = serde_json::from_slice::<Vec<Value>>(&bytes).unwrap_or_default();
    let mut sites: Vec<Value> = listed
        .into_iter()
        .filter_map(|site| serde_json::from_value::<AppSite>(site).ok())
        .filter(|site| {
            !site.host.is_empty()
                && site.host.chars().count() < 300
                && site.visits.is_finite()
                && site.last_visit.is_finite()
        })
        .map(|site| {
            json!({
                "host": site.host,
                "url": site.url.chars().take(2000).collect::<String>(),
                "title": site.title.chars().take(300).collect::<String>(),
                "visits": site.visits.round().max(1.0) as i64,
                "lastVisit": ((site.last_visit + FROM_2001) * 1000.0).round() as i64,
            })
        })
        .collect();
    newest(&mut sites);
    Ok(sites)
}

/// A number as JavaScript writes it: whole ones without a decimal point.
fn whole(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

fn newest(sites: &mut Vec<Value>) {
    if sites.len() > LIMIT {
        let at = |site: &Value| site["lastVisit"].as_f64().unwrap_or(0.0);
        sites.sort_by(|a, b| at(b).total_cmp(&at(a)));
        sites.truncate(LIMIT);
    }
}
