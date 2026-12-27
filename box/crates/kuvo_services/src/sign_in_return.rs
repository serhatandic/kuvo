//! A sign-in's page that returns to an address on this computer (PROTOCOL.md, "Signing in"): the
//! return its page names, whether an address pasted from another computer is that return, and that
//! address loaded here, as the browser would have. With what a client is told of one that ended
//! without signing in. The Work Queue's sign-ins (Accounts) and Your Servers' use them alike.

use http::StatusCode;
use kuvo_server::Refusal;
use serde_json::{Value, json};
use std::time::Duration;

pub use kuvo_protocol::sign_in_return::{callback_of, is_return, loopback};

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

/// How many times a page on this computer may send the browser on, as it's followed here.
const HOPS: usize = 5;

/// Where a sign-in page on this computer itself (a program's own start page on `127.0.0.1`), which
/// a browser on another computer can't open, leads (#5635), as followed here.
#[derive(Debug, PartialEq, Eq)]
pub enum Followed {
    /// The page on the web it sends the browser to: opened from the other computer instead, it
    /// comes back as any other does (its return forwarded or pasted, and loaded here).
    Web(String),
    /// A page of its own (or one not on the web): only a browser here can open it.
    OwnPage,
    /// It couldn't be followed now (no answer, or an error).
    Unreached,
}

/// Whether `url` is on this computer itself: `localhost`, any `127.x` address, `[::1]` or `0.0.0.0`.
fn on_this_computer(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        None => false,
    }
}

/// An agent can listen on either loopback even when the computer lists only one for localhost.
/// Keep the URL (including Host and port) as given. Only the connection address varies.
fn local_client(timeout: Duration) -> reqwest::Result<reqwest::Client> {
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy().timeout(timeout);
    #[cfg(any(target_os = "linux", windows))]
    let builder = builder.resolve_to_addrs("localhost", &[
        (std::net::Ipv4Addr::LOCALHOST, 0).into(),
        (std::net::Ipv6Addr::LOCALHOST, 0).into(),
    ]);
    builder.build()
}

/// A sign-in page on this computer itself, followed here, through its own hops, to where it leads.
pub async fn page_on_the_web(page: &str) -> Followed {
    let Ok(client) = local_client(Duration::from_secs(10)) else { return Followed::Unreached };
    let Ok(mut at) = url::Url::parse(page) else { return Followed::OwnPage };
    for _ in 0..=HOPS {
        if !on_this_computer(&at) {
            // (Only a page on the web over https: an address on a network of this computer's own
            // isn't one a browser elsewhere should be sent to.)
            return if at.scheme() == "https" { Followed::Web(at.to_string()) } else { Followed::OwnPage };
        }
        let Ok(response) = client.get(at.clone()).send().await else { return Followed::Unreached };
        let status = response.status();
        if status.is_server_error() || status.is_client_error() { return Followed::Unreached }
        let Some(to) = status.is_redirection().then(|| response.headers().get(http::header::LOCATION).and_then(|to| to.to_str().ok()).map(str::to_owned)).flatten() else { return Followed::OwnPage };
        let Ok(next) = at.join(&to) else { return Followed::OwnPage };
        at = next;
    }
    Followed::OwnPage
}

/// Load a sign-in's return here, as the browser would have: a redirect to another address on this
/// computer is followed (a program's own return that hands on to Kuvo's, #5635), one elsewhere
/// isn't, and one that's gone by then ends it. `accepted`: it must have taken it (2xx or 3xx).
pub async fn load(url: &str, accepted: bool) -> Result<Value, Refusal> {
    let Some(url) = sign_in_return(url) else {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn't an address a sign-in returns to on this computer."));
    };
    let client = local_client(Duration::from_secs(15))
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|_| Refusal::new(StatusCode::BAD_GATEWAY, "Nothing on this computer took it. Start the sign-in again."))?;
    // (Whether it was taken is the return's own answer; what it hands on to is only delivered.)
    let status = response.status();
    let mut hop = status;
    let mut at = url::Url::parse(&url).ok();
    let mut next = response.headers().get(http::header::LOCATION).and_then(|to| to.to_str().ok()).map(str::to_owned);
    let _ = response.bytes().await;
    for _ in 0..HOPS {
        let Some(to) = next.take().filter(|_| hop.is_redirection()).and_then(|to| at.as_ref()?.join(&to).ok()).filter(|to| to.scheme() == "http" && on_this_computer(to)) else { break };
        // (Gone already: the return was taken, as its program ended.)
        let Ok(response) = client.get(to.clone()).send().await else { break };
        hop = response.status();
        next = response.headers().get(http::header::LOCATION).and_then(|to| to.to_str().ok()).map(str::to_owned);
        at = Some(to);
        let _ = response.bytes().await;
    }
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
    } else if lower.contains("access_denied") || said.starts_with(TURNED_DOWN) {
        TURNED_DOWN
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

/// (The button beside it says Try Again. An older box says that here too: only this is kept.)
const TURNED_DOWN: &str = "The sign-in was turned down on its page.";

/// Words already a client's, passed on as they are.
const KNOWN: &[&str] = &[
    "The service couldn’t sign you in just now. Try again in a moment.",
    "That page was from an earlier sign-in. Try again to sign in.",
    "Signing in didn’t work (invalid grant).",
    "Claude Code's sign-in ended before it finished.",
    "The sign-in ended before it finished. Try again.",
    "That code didn't work. Start again, and paste the code from the page this sign-in opens.",
    "Claude didn't take that code. Start again for a new one.",
    "GitHub didn’t finish signing in. Start again for a new code.",
    kuvo_agents::resident::ACCOUNT_ALREADY_ADDED,
];


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_account_failure_keeps_the_box_words() {
        let message = serde_json::json!(kuvo_agents::resident::ACCOUNT_ALREADY_ADDED);
        assert_eq!(failure_words(false, Some(&message)), kuvo_agents::resident::ACCOUNT_ALREADY_ADDED);
    }

    /// A program's page on this computer, answering each path as given: (path, status, Location).
    async fn program(host: &str, answers: Vec<(&'static str, u16, Option<String>)>) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind((host, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = asked.clone();
        let answers: Vec<(&str, u16, Option<String>)> = answers.into_iter().map(|(path, status, to)| (path, status, to.map(|to| to.replace("{port}", &port.to_string())))).collect();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..read]).split(' ').nth(1).unwrap_or_default().to_owned();
                kept.lock().unwrap().push(path.clone());
                let (status, to) = answers.iter().find(|(at, ..)| path.split('?').next() == Some(*at)).map_or((404, None), |(_, status, to)| (*status, to.clone()));
                let location = to.map(|to| format!("Location: {to}\r\n")).unwrap_or_default();
                let _ = stream.write_all(format!("HTTP/1.1 {status} X\r\n{location}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
            }
        });
        (port, asked, server)
    }

    /// A program's start page on this computer is followed here, through its own hops, to the page
    /// on the web it sends the browser to; one that is a page of its own leads to none (#5635).
    #[tokio::test]
    async fn a_page_on_this_computer_is_followed_to_the_page_on_the_web_it_leads_to() {
        let (port, _, server) = program("127.0.0.1", vec![
            ("/start", 302, Some("/authorize".into())),
            ("/authorize", 307, Some("https://idp.example.test/login?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcb&state=s".into())),
            ("/own", 200, None),
            ("/lan", 302, Some("http://192.168.1.20/login".into())),
        ]).await;
        assert_eq!(page_on_the_web(&format!("http://127.0.0.1:{port}/start")).await,
            Followed::Web(format!("https://idp.example.test/login?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcb&state=s")));
        assert_eq!(page_on_the_web(&format!("http://127.0.0.1:{port}/own")).await, Followed::OwnPage);
        assert_eq!(page_on_the_web(&format!("http://127.0.0.1:{port}/lan")).await, Followed::OwnPage, "not on the web");
        assert_eq!(page_on_the_web(&format!("http://127.0.0.1:{port}/gone")).await, Followed::Unreached);
        assert_eq!(page_on_the_web("https://idp.example.test/login").await, Followed::Web("https://idp.example.test/login".into()), "a page on the web is itself");
        server.abort();
    }

    /// A program's return, loaded here, that hands on to Kuvo's own return on this computer is
    /// followed there (so a server's sign-in finishes); whether it was taken is the return's own
    /// answer.
    #[tokio::test]
    async fn a_return_that_hands_on_to_another_address_here_is_followed_there() {
        let (port, asked, server) = program("127.0.0.1", vec![
            ("/cb", 302, Some("http://127.0.0.1:{port}/mcp/oauth/callback?code=k&state=s2".into())),
            ("/mcp/oauth/callback", 404, None),
        ]).await;
        assert_eq!(load(&format!("http://127.0.0.1:{port}/cb?code=c&state=s"), true).await.ok(), Some(json!({"status":302})));
        assert_eq!(*asked.lock().unwrap(), ["/cb?code=c&state=s", "/mcp/oauth/callback?code=k&state=s2"]);
        server.abort();
    }

    #[tokio::test]
    async fn localhost_reaches_the_sign_in_program_on_either_loopback() {
        for host in ["127.0.0.1", "::1"] {
            let (port, asked, server) = program(host, vec![
                ("/start", 302, Some("https://example.test/login".into())),
                ("/callback", 200, None),
            ]).await;
            let here = format!("http://localhost:{port}");
            assert_eq!(page_on_the_web(&format!("{here}/start")).await, Followed::Web("https://example.test/login".into()), "{host}");
            assert_eq!(load(&format!("{here}/callback?code=c&state=s"), true).await.ok(), Some(json!({"status":200})), "{host}");
            assert_eq!(*asked.lock().unwrap(), ["/start", "/callback?code=c&state=s"]);
            server.abort();
        }
    }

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
