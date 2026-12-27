use kuvo_protocol::PathValue;
use percent_encoding::percent_decode_str;

fn decode(raw: &str, allow_backslashes: bool) -> Option<String> {
    for (index, byte) in raw.bytes().enumerate() {
        if byte == b'%'
            && !raw
                .as_bytes()
                .get(index + 1..index + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
    }
    let part = percent_decode_str(raw).decode_utf8().ok()?;
    if part
        .bytes()
        .any(|b| b.is_ascii_control() || (!allow_backslashes && b == b'\\'))
    {
        return None;
    }
    Some(part.into_owned())
}

fn encode(part: &str, punctuation: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric()
            || b"-_.!~*()".contains(&byte)
            || punctuation.contains(&byte)
        {
            result.push(char::from(byte));
        } else {
            write!(result, "%{byte:02X}").expect("writing to String");
        }
    }
    result
}

fn ascii(part: &str) -> String {
    part.chars().filter(char::is_ascii).collect()
}

/// A folder or file by its full path, on any system: `/work`, `C:\work`, `C:/work`, `\\server\share`.
#[cfg(debug_assertions)]
fn full_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.len() > 1 && value.starts_with('/')
        || value.starts_with(r"\\")
        || bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\')
}

/// The first value of a request's query that holds a full path its route doesn't declare. Such a
/// route works on a Mac and refuses every folder on Windows, so a developer build refuses it
/// everywhere. (What a person typed to find something isn't a folder the route takes.)
#[cfg(debug_assertions)]
pub(crate) fn undeclared(path: &str, declared: impl Fn(&str) -> bool) -> Option<String> {
    let (_, query) = path.split_once('?')?;
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, value)| !matches!(&**name, "q" | "find") && full_path(value) && !declared(name))
        .map(|(name, _)| name.into_owned())
}

/// A request's address with one spelling for each path, or none for one that's refused. `names` is
/// what a query value of this route names, as the route declares it (`Route::paths`): only such a
/// value may hold a backslash.
pub(crate) fn canonical(path: &str, names: impl Fn(&str, &str) -> Option<PathValue>) -> Option<String> {
    if path.contains('#') || path.starts_with(' ') || path.ends_with(' ') {
        return None;
    }
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let mut result = Vec::new();
    for raw in path.split('/').filter(|raw| !raw.is_empty()) {
        let part = decode(raw, false)?;
        if part.contains('/') || matches!(ascii(&part).as_str(), "." | "..") {
            return None;
        }
        result.push(encode(&part, b"'$&+,;=:@"));
    }
    let route = result.join("/");
    let mut path = route.clone();
    for (index, raw) in query.split('&').filter(|raw| !raw.is_empty()).enumerate() {
        path.push(if index == 0 { '?' } else { '&' });
        let (name, value) = raw.split_once('=').map_or((raw, None), |(name, value)| (name, Some(value)));
        let name = decode(&name.replace('+', " "), false)?;
        if steps_back(&name) {
            return None;
        }
        path.push_str(&encode(&name, b"$,;:@/?"));
        let Some(value) = value else { continue };
        let value = decode(&value.replace('+', " "), true)?;
        // (Looked up only where it matters: most requests name no folder.)
        let named = if value.contains('\\') || steps_back(&value) { names(&route, &name) } else { None };
        if value.contains('\\') && named.is_none() || steps_back(&value) && named != Some(PathValue::ProjectKey) {
            return None;
        }
        path.push('=');
        path.push_str(&encode(&value, b"$,;:@/?"));
    }
    Some(path)
}

/// Whether a value has `..` between separators, a Windows path's included.
fn steps_back(value: &str) -> bool {
    value.split(['/', '\\']).any(|piece| ascii(piece) == "..")
}
