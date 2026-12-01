//! A sign-in's page that returns to an address on this computer (PROTOCOL.md, "Signing in"): the
//! return its page names, whether an address pasted from another computer is that return, and that
//! address loaded here, as the browser would have. With what a client is told of one that ended
//! without signing in. The Work Queue's sign-ins (Accounts) and Your Servers' use them alike.

use http::StatusCode;
use kuvo_server::Refusal;
use serde_json::{Value, json};
use std::time::Duration;

/// The names a sign-in page gives the address it returns to.
const RETURN_NAMES: &[&str] = &["redirect_uri", "redirect_url", "redirect", "callback", "return_to"];

/// `value` as an address on this computer itself.
pub fn loopback(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]").then_some(url)
}

/// Where a sign-in's page returns to on this computer, over http at a port, and the `state` it
/// carries: once each.
pub fn callback_of(page: &str) -> Option<(url::Url, String)> {
    let page = url::Url::parse(page).ok()?;
    let states: Vec<String> = page.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).collect();
    let [state] = states.as_slice() else { return None };
    if state.is_empty() {
        return None;
    }
    RETURN_NAMES.iter().find_map(|name| {
        let target = page.query_pairs().find(|(key, _)| key == name)?.1.into_owned();
        let callback = loopback(&target)?;
        (callback.scheme() == "http" && callback.port().is_some()).then(|| (callback, state.clone()))
    })
}

/// Whether `value` is the return to `callback` with `state`: the same place, its state once, and
/// what the callback's address carried kept.
pub fn is_return(value: &str, callback: &url::Url, state: &str) -> bool {
    let Some(actual) = loopback(value) else { return false };
    let states: Vec<String> = actual.query_pairs().filter(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).collect();
    actual.origin() == callback.origin()
        && actual.path() == callback.path()
        && states.as_slice() == [state.to_owned()]
        && callback.query_pairs().all(|(name, value)| actual.query_pairs().find(|(key, _)| *key == name).is_some_and(|(_, given)| given == value))
}

/// An address a sign-in returns to on this computer, as its page sent the browser there: over
/// http, at a port, with what the page sent back (a query), written in the characters an address
/// holds as it is, so it's loaded exactly as written. Without its fragment, which a browser
/// doesn't send.
fn sign_in_return(url: &str) -> Option<String> {
    static RETURN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(http://(?:127\.0\.0\.1|localhost|\[::1\]):([1-9][0-9]{0,4})",
            r"(?:/(?:[A-Za-z0-9\-._~!$&'()*+,;=:@/]|%[0-9A-Fa-f]{2})*)?",
            r"\?(?:[A-Za-z0-9\-._~!$&'()*+,;=:@/?]|%[0-9A-Fa-f]{2})+)(?:#.*)?$",
        ))
        .expect("the return's shape")
    });
    if url.len() > 8192 || !url.bytes().all(|byte| (b'!'..=b'~').contains(&byte)) || url.contains('\\') {
        return None;
    }
    let found = RETURN.captures(url)?;
    let port: u32 = found[2].parse().ok()?;
    (port <= 65535).then(|| found[1].to_owned())
}

/// Load a sign-in's return here, as the browser would have, no further than it answers (a
/// redirect isn't followed). `accepted`: it must have taken it (2xx or 3xx).
pub async fn load(url: &str, accepted: bool) -> Result<Value, Refusal> {
    let Some(url) = sign_in_return(url) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn't an address a sign-in returns to on this computer."));
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    let status = response.status();
    let _ = response.bytes().await;
    if accepted && !(status.is_success() || status.is_redirection()) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "That address didn’t finish signing in. Paste the address from this sign-in or start again.",
        ));
    }
    Ok(json!({ "status": status.as_u16() }))
}

/// What a client says of a sign-in that ended without signing in: timed out, or failed with
/// OpenCode's `message` (a page that sends back an error hands OpenCode its OAuth code, as
/// `access_denied` when you turn it down there, which it passes on as it is).
pub fn failure_words(expired: bool, message: Option<&Value>) -> String {
    if expired {
        return "The sign-in timed out. Try again.".into();
    }
    let said = message.and_then(Value::as_str).map(str::trim).unwrap_or("");
    let lower = said.to_lowercase();
    let words = if said.is_empty() {
        "Signing in didn’t work."
    } else if lower.contains("access_denied") {
        "The sign-in was turned down on its page. Try again to sign in."
    } else if lower.contains("server_error") || lower.contains("temporarily_unavailable") {
        "The service couldn’t sign you in just now. Try again in a moment."
    } else if lower.contains("state mismatch") || lower.contains("state_mismatch") {
        // (The page's answer was for another try: an address pasted from an earlier sign-in.)
        "That page was from an earlier sign-in. Try again to sign in."
    } else if lower == "invalid_grant" {
        "Signing in didn’t work (invalid grant)."
    } else if KNOWN.contains(&said) {
        said
    } else {
        "Signing in didn’t work."
    };
    words.into()
}

/// Words already a client's, passed on as they are.
const KNOWN: &[&str] = &[
    "The sign-in was turned down on its page. Try again to sign in.",
    "The service couldn’t sign you in just now. Try again in a moment.",
    "That page was from an earlier sign-in. Try again to sign in.",
    "Signing in didn’t work (invalid grant).",
    "Claude Code's sign-in ended before it finished.",
    "The sign-in ended before it finished. Try again.",
    "That code didn't work. Start again, and paste the code from the page this sign-in opens.",
    "Claude didn't take that code. Start again for a new one.",
    "GitHub didn’t finish signing in. Start again for a new code.",
];


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computers_own_return_is_loaded() {
        assert_eq!(
            sign_in_return("http://127.0.0.1:1455/auth/callback?code=x&state=y#frag").as_deref(),
            Some("http://127.0.0.1:1455/auth/callback?code=x&state=y")
        );
        for refused in [
            "https://127.0.0.1:1455/cb?code=x",
            "http://example.com:1455/cb?code=x",
            "http://127.0.0.1/cb?code=x",
            "http://127.0.0.1:70000/cb?code=x",
            "http://127.0.0.1:1455/cb",
            "http://127.0.0.1:1455/c b?code=x",
        ] {
            assert_eq!(sign_in_return(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_page_names_its_return_and_a_pasted_address_must_be_it() {
        let page = "https://auth.example.test/authorize?client_id=c&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback%3Fkeep%3D1&state=abc";
        let (callback, state) = callback_of(page).unwrap();
        assert_eq!((callback.as_str(), state.as_str()), ("http://localhost:1455/auth/callback?keep=1", "abc"));
        assert!(is_return("http://localhost:1455/auth/callback?keep=1&code=z&state=abc", &callback, &state));
        assert!(!is_return("http://localhost:1455/auth/callback?code=z&state=abc", &callback, &state), "what it carried is kept");
        assert!(!is_return("http://localhost:1455/auth/callback?keep=1&code=z&state=other", &callback, &state));
        assert!(!is_return("http://localhost:1456/auth/callback?keep=1&state=abc", &callback, &state));
        assert_eq!(callback_of("https://auth.example.test/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fcb&state=a&state=b"), None);
    }

}
