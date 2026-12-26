//! Which project a request has OpenCode open, however the request says so: OpenCode goes by the
//! address's `location[directory]`, then by the header, a new conversation by its body, and what's
//! asked of a conversation by that one's folder. A project that's held is opened by none of them:
//! what only reads is asked without the folder, anything else is refused.
//! (Tried with 2.2.6 and 2.4.4.)

use std::{borrow::Cow, path::Path};

use http::{HeaderMap, Method};
use percent_encoding::percent_decode_str;
use serde_json::Value;

use crate::{lifetime::Lease, proxy::DIRECTORY};

pub(crate) const REFUSED: &str = "This project would start things of its own in OpenCode. Say yes or no to them in Kuvo first.";

/// How a request is passed on.
pub(crate) struct Way {
    pub path: String,
    pub headers: HeaderMap,
}

impl Lease {
    /// `path` and `headers` as they may be passed on; none for what would open a project that's held.
    pub(crate) async fn way(&self, method: &Method, path: &str, headers: &HeaderMap, body: Option<&Value>) -> Option<Way> {
        if roundabout(path) {
            return None;
        }
        let session = opened_session(method, path);
        if let Some(id) = &session
            && let Some(folder) = self.folder_of(id).await?
            && !self.may_open(&folder, Some(id)).await
        {
            return None;
        }
        let mut open = true;
        for folder in named(path, headers, body) {
            open = open && self.may_open(&folder, session.as_deref()).await;
        }
        if open {
            return Some(Way { path: path.to_owned(), headers: headers.clone() });
        }
        if !matches!(*method, Method::GET | Method::HEAD | Method::DELETE) {
            return None;
        }
        let mut headers = headers.clone();
        headers.remove(DIRECTORY);
        Some(Way { path: without_folder(path), headers })
    }

    /// (A path from no known folder on could be any: it's left closed.)
    async fn may_open(&self, folder: &str, session: Option<&str>) -> bool {
        Path::new(folder).is_absolute() && self.opens_folder(folder.to_owned(), session.map(str::to_owned)).await
    }

    /// The folder of a conversation OpenCode has, which it says without opening it. Some(None): it
    /// has no such conversation. None: it can't be told.
    async fn folder_of(&self, session: &str) -> Option<Option<String>> {
        let answer = self.request(Method::GET, &format!("api/session/{}", crate::api::segment(session)))
            .timeout(crate::api::WAIT).send().await.ok()?;
        if answer.status() == http::StatusCode::NOT_FOUND {
            return Some(None);
        }
        let answer: Value = answer.error_for_status().ok()?.json().await.ok()?;
        let session = answer.get("data").unwrap_or(&answer);
        Some(Some(session["location"]["directory"].as_str().or_else(|| session["directory"].as_str())?.to_owned()))
    }
}

/// The conversation whose folder a request opens. (These read or change only what's kept of it.)
fn opened_session(method: &Method, path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or_default().trim_start_matches('/');
    let mut parts = path.strip_prefix("api/session/")?.split('/');
    // (`global` stands for those of a folder, which is then named beside it.)
    let id = parts.next().filter(|id| !id.is_empty() && *id != "global")?;
    let kept = match (parts.next(), parts.next()) {
        (None, _) => true,
        (Some("message"), _) | (Some("form" | "diff" | "context"), None) => *method == Method::GET,
        (Some("interrupt"), None) => true,
        _ => false,
    };
    let id = percent_decode_str(id).decode_utf8().ok()?.into_owned();
    (!kept && crate::sessions::valid_id(&id)).then_some(id)
}

/// Whether an address has steps back in it, which would make it another one on its way.
fn roundabout(path: &str) -> bool {
    let route = path.split(['?', '#']).next().unwrap_or_default();
    route.split(['/', '\\']).any(|part| matches!(&*percent_decode_str(part).decode_utf8_lossy(), "." | ".."))
}

/// Every folder a request names, in whichever way. (One that's encoded once more counts as both.)
fn named(path: &str, headers: &HeaderMap, body: Option<&Value>) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for (name, value) in query(path).filter(|(name, _)| places(name)) {
        match serde_json::from_str::<Value>(&value) {
            Ok(place) if name.eq_ignore_ascii_case("location") => in_body(&place, 0, &mut named),
            _ => named.push(value.into_owned()),
        }
    }
    named.extend(headers.get_all(DIRECTORY).iter().map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()));
    if let Some(body) = body {
        in_body(body, 0, &mut named);
    }
    let decoded: Vec<_> = named.iter().filter(|name| name.contains('%')).map(|name| percent_decode_str(name).decode_utf8_lossy().into_owned()).collect();
    // (A header is always encoded: as it stands, one is no path.)
    named.retain(|name| !name.is_empty() && (!name.contains('%') || Path::new(name).is_absolute()));
    named.extend(decoded);
    named
}

/// The folders a body names: a new conversation's, or where one is moved to.
fn in_body(value: &Value, depth: usize, into: &mut Vec<String>) {
    const DEEPEST: usize = 3;
    for (name, value) in value.as_object().into_iter().flatten() {
        match value {
            Value::String(folder) if name == "directory" => into.push(folder.clone()),
            Value::Object(_) if depth < DEEPEST => in_body(value, depth + 1, into),
            _ => {}
        }
    }
}

fn query(path: &str) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
    url::form_urlencoded::parse(path.split_once('?').map_or("", |(_, query)| query).as_bytes())
}

/// Whether a field of an address says where a request is for. (`directory` alone only picks rows.)
fn places(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "location" || name.starts_with("location[") || name.starts_with("location.")
}

fn without_folder(path: &str) -> String {
    let mut kept = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in query(path).filter(|(name, _)| !places(name)) {
        kept.append_pair(&name, &value);
    }
    let (route, query) = (path.split('?').next().unwrap_or_default(), kept.finish());
    if query.is_empty() { route.to_owned() } else { format!("{route}?{query}") }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_folder_is_found_however_a_request_names_it() {
        let none = HeaderMap::new();
        let from = |path: &str| named(path, &none, None);
        assert_eq!(from("api/mcp?location%5Bdirectory%5D=%2Fwork%2Fshop"), ["/work/shop"]);
        assert_eq!(from("api/mcp?location[directory]=/work/a&x=1&location[directory]=/work/b"), ["/work/a", "/work/b"]);
        assert_eq!(from("api/mcp?location=%7B%22directory%22%3A%22%2Fwork%22%7D"), ["/work"]);
        assert_eq!(from("api/mcp?location%5Bdirectory%5D=%252Fwork"), ["/work"]);
        assert!(from("api/session?directory=%2Fwork&limit=5").is_empty());
        assert_eq!(named("api/mcp", &crate::api::folder_header("/work/a b"), None), ["/work/a b"]);
        assert_eq!(named("api/session", &none, Some(&json!({"location": {"directory": "/work"}, "text": "directory"}))), ["/work"]);
        let both = named("api/mcp?location[directory]=/work/a", &crate::api::folder_header("/work/b"), None);
        assert_eq!(both, ["/work/a", "/work/b"]);
        assert_eq!(without_folder("api/mcp?limit=5&location%5Bdirectory%5D=%2Fwork"), "api/mcp?limit=5");
        assert_eq!(without_folder("api/mcp?location[directory]=/work"), "api/mcp");
    }

    #[test]
    fn what_opens_a_conversations_folder_is_told_from_what_reads_it() {
        let opens = |method: Method, path: &str| opened_session(&method, path).is_some();
        for (method, tail) in [(Method::GET, "/permission"), (Method::POST, "/prompt"), (Method::POST, "/compact"), (Method::POST, "/something-new"), (Method::POST, "/form/f/reply"), (Method::GET, "/todo")] {
            assert!(opens(method, &format!("api/session/ses_1{tail}")), "{tail}");
        }
        for (method, tail) in [(Method::GET, ""), (Method::PATCH, ""), (Method::DELETE, ""), (Method::GET, "/message?order=asc"), (Method::GET, "/message/msg_1"), (Method::GET, "/form")] {
            assert!(!opens(method, &format!("api/session/ses_1{tail}")), "{tail}");
        }
        assert!(roundabout("api/session/ses_1/message/../permission") && roundabout("api/session/ses_1/message/%2e%2E/permission"));
        assert!(!roundabout("api/session/ses_1/message?path=../a") && !roundabout("api/session/ses_1..2"));
        assert!(!opens(Method::POST, "api/session") && !opens(Method::POST, "api/session/global/form/f/reply"));
    }
}
