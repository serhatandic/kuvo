//! The callback URL contract shared by the box and its connection layer.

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
