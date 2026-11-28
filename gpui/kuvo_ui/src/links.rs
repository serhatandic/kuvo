//! Opening a link outside the app, in the browser: the one way every part of the app does it.
//! A web page of the open web is marked as coming from the app (`utm_source=kuvo`,
//! `utm_medium=app`, `utm_content=` the place that opened it); a link to sign in, a signed one,
//! one to this computer, one that's no web page, or one already marked is opened as it was given.

use gpui::App;
use std::borrow::Cow;

/// The place in the app a link is opened from: what `utm_content` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    HelpMenu,
    WhatsNew,
    Conversation,
    WorkQueue,
    Marketplace,
    Settings,
    /// The changes panel's branches (a pull request's page).
    Branches,
    Permissions,
    /// A sign-in or a connection's page: opened as given, never marked.
    SignIn,
}

impl Place {
    /// Its name in `utm_content`; none for a place whose links are never marked.
    fn content(self) -> Option<&'static str> {
        Some(match self {
            Place::HelpMenu => "help_menu",
            Place::WhatsNew => "whats_new",
            Place::Conversation => "conversation",
            Place::WorkQueue => "work_queue",
            Place::Marketplace => "marketplace",
            Place::Settings => "settings",
            Place::Branches => "branches",
            Place::Permissions => "permissions",
            Place::SignIn => return None,
        })
    }
}

/// Opens `url` outside the app, as opened from `place`.
pub fn open(url: &str, place: Place, cx: &App) {
    cx.open_url(&marked(url, place));
}

/// `url` as it opens from `place`: a web page marked with where it came from, its own query and
/// `#fragment` kept as they are; anything that isn't to be marked, byte for byte as given.
pub fn marked(url: &str, place: Place) -> Cow<'_, str> {
    let Some(content) = place.content() else { return Cow::Borrowed(url) };
    let Some(parts) = Parts::of(url) else { return Cow::Borrowed(url) };
    if parts.local() || parts.query_keys().any(|key| key.to_ascii_lowercase().starts_with("utm_") || signed(key)) {
        return Cow::Borrowed(url);
    }
    let (before, fragment) = url.split_at(parts.fragment_at);
    let joiner = match parts.query {
        None => "?",
        Some(query) if query.is_empty() || query.ends_with('&') => "",
        Some(_) => "&",
    };
    Cow::Owned(format!("{before}{joiner}utm_source=kuvo&utm_medium=app&utm_content={content}{fragment}"))
}

/// A query key that makes a link signed, or one that carries a secret or a sign-in's step.
fn signed(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(key.as_str(), "signature" | "sig" | "token" | "code" | "state" | "access_token" | "id_token")
        || key.starts_with("x-amz-")
        || key.starts_with("x-goog-")
}

/// A web address, in the parts that say whether it's marked.
struct Parts<'a> {
    host: &'a str,
    query: Option<&'a str>,
    /// Where its `#fragment` starts (its end, with none).
    fragment_at: usize,
}

impl<'a> Parts<'a> {
    /// An `http:` or `https:` address's parts; none for any other.
    fn of(url: &'a str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let fragment_at = url.find('#').unwrap_or(url.len());
        let start = scheme.len() + 3;
        let authority_end = rest.find(['/', '?', '#']).map_or(url.len(), |at| start + at);
        let authority = &url[start..authority_end];
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or(v6),
            None => host.split(':').next().unwrap_or(host),
        };
        let query = url[..fragment_at].split_once('?').map(|(_, query)| query);
        Some(Self { host, query, fragment_at })
    }

    /// This computer's own address.
    fn local(&self) -> bool {
        let host = self.host.trim_end_matches('.').to_ascii_lowercase();
        host == "localhost" || host.ends_with(".localhost") || host == "::1" || host.starts_with("127.")
    }

    fn query_keys(&self) -> impl Iterator<Item = &'a str> {
        self.query.into_iter().flat_map(|query| query.split('&')).map(|pair| pair.split('=').next().unwrap_or(pair)).filter(|key| !key.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::{Place, marked};

    const MARK: &str = "utm_source=kuvo&utm_medium=app";

    #[test]
    fn a_web_page_is_marked_with_the_place_that_opened_it() {
        for (place, content) in [(Place::HelpMenu, "help_menu"), (Place::WhatsNew, "whats_new"), (Place::Conversation, "conversation"), (Place::WorkQueue, "work_queue"), (Place::Marketplace, "marketplace"), (Place::Settings, "settings"), (Place::Branches, "branches"), (Place::Permissions, "permissions")] {
            assert_eq!(marked("https://www.kuvo.run/code/docs/", place), format!("https://www.kuvo.run/code/docs/?{MARK}&utm_content={content}"));
        }
        assert_eq!(marked("http://example.com", Place::Conversation), format!("http://example.com?{MARK}&utm_content=conversation"));
        assert_eq!(marked("HTTPS://Example.com/a", Place::Conversation), format!("HTTPS://Example.com/a?{MARK}&utm_content=conversation"));
    }

    #[test]
    fn its_own_query_and_fragment_are_kept() {
        assert_eq!(marked("https://example.com/a?b=1&c=two#part", Place::Conversation), format!("https://example.com/a?b=1&c=two&{MARK}&utm_content=conversation#part"));
        assert_eq!(marked("https://example.com/a#part?x=1", Place::Settings), format!("https://example.com/a?{MARK}&utm_content=settings#part?x=1"));
        assert_eq!(marked("https://example.com/a?", Place::Settings), format!("https://example.com/a?{MARK}&utm_content=settings"));
        assert_eq!(marked("https://example.com/a?b=1&", Place::Settings), format!("https://example.com/a?b=1&{MARK}&utm_content=settings"));
        assert_eq!(marked("https://example.com#", Place::Settings), format!("https://example.com?{MARK}&utm_content=settings#"));
    }

    #[test]
    fn what_is_never_marked_opens_byte_for_byte() {
        let untouched = [
            // Already marked.
            ("https://example.com/?utm_source=news", Place::Conversation),
            ("https://example.com/?a=1&UTM_campaign=x#f", Place::Conversation),
            // Signed, or carrying a secret or a sign-in's step.
            ("https://bucket.s3.amazonaws.com/f.png?X-Amz-Algorithm=AWS4&X-Amz-Signature=ab", Place::Conversation),
            ("https://example.com/f?Signature=abc&Expires=1", Place::Conversation),
            ("https://example.com/f?token=abc", Place::Conversation),
            ("https://example.com/f?sig=abc", Place::Conversation),
            ("https://example.com/cb?code=abc&state=xyz", Place::Conversation),
            ("https://example.com/cb?state=xyz", Place::Conversation),
            ("https://storage.googleapis.com/f?X-Goog-Signature=ab", Place::Conversation),
            // This computer.
            ("http://localhost:3000/", Place::Conversation),
            ("http://127.0.0.1:8080/x?y=1", Place::Conversation),
            ("http://[::1]:8080/", Place::Conversation),
            ("http://app.localhost/", Place::Conversation),
            // Not a web page: files, mail, the app's own and other apps' links.
            ("file:///Users/me/notes.md", Place::Conversation),
            ("mailto:help@example.com?subject=Hi", Place::HelpMenu),
            ("kuvo-code://session/ses_1", Place::Conversation),
            ("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture", Place::Permissions),
            ("vscode://file/x", Place::Conversation),
            // Sign-ins and connections, whatever they look like.
            ("https://github.com/login/device", Place::SignIn),
            ("https://accounts.example.com/authorize?client_id=1&redirect_uri=x", Place::SignIn),
            // Not an address at all.
            ("", Place::Conversation),
            ("example.com", Place::Conversation),
        ];
        for (url, place) in untouched {
            assert!(matches!(marked(url, place), std::borrow::Cow::Borrowed(same) if same == url), "{url} should open as given");
        }
    }

    #[test]
    fn a_key_that_only_looks_like_one_is_still_marked() {
        // (`code` or `token` inside another key's name, or in a value, signs nothing.)
        assert_eq!(marked("https://example.com/?zipcode=1&q=token", Place::Conversation), format!("https://example.com/?zipcode=1&q=token&{MARK}&utm_content=conversation"));
        // A user name and password in the address don't hide its host.
        assert_eq!(marked("https://me@example.com/", Place::Conversation), format!("https://me@example.com/?{MARK}&utm_content=conversation"));
        assert!(marked("http://me@localhost/", Place::Conversation) == "http://me@localhost/");
    }
}
