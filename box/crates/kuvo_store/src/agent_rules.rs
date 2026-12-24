//! Your own rules for what agents ask (`permissions` in a computer's settings), as a session keeps
//! them: they hold in every mode. Each is spelled the ways an agent names the same command, file
//! or website, and the one that counts comes last: a more exact one over a wider one, and what's
//! never allowed over everything.

use std::path::Path;

/// One rule: what an agent wants to do, with what, and whether it may.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: String,
}

/// Everything, as one of your own rules says it. (`*` alone is the mode's: it's what a session's
/// mode is known by.)
pub const EVERYTHING: &str = "**";

/// Whether `effect` holds back whatever else is said: never allowed, or one a newer Kuvo has.
pub fn denies(effect: &str) -> bool {
    !matches!(effect, "allow" | "ask")
}

/// `rules` as a session keeps them, after its mode's own. `~` is the person's folder, `person`.
pub fn held<'a>(rules: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>, person: Option<&Path>) -> Vec<Rule> {
    let mut rules: Vec<_> = rules.into_iter().collect();
    let exact = |pattern: &str| pattern.chars().filter(|each| !matches!(each, '*' | '?')).count();
    rules.sort_by_key(|(_, resource, effect)| (denies(effect), exact(resource)));
    let mut held = Vec::new();
    for (action, resource, effect) in rules {
        let actions: &[&str] = if action == "edit" { &["edit", "write", "patch"] } else { &[action] };
        for resource in spelled(action, resource, effect, person) {
            held.extend(actions.iter().map(|action| Rule { action: (*action).to_owned(), resource: resource.clone(), effect: effect.to_owned() }));
        }
    }
    held
}

/// What `rules` come to for one thing an agent asks by `name`; none: no rule is for it.
pub fn says<'a>(rules: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>, person: Option<&Path>, action: &str, name: &str) -> Option<String> {
    let name = at_home(name, person);
    held(rules, person).into_iter().rev().find(|rule| rule.action == action && crate::skills::matches_glob(&rule.resource, &name)).map(|rule| rule.effect)
}

fn spelled(action: &str, pattern: &str, effect: &str, person: Option<&Path>) -> Vec<String> {
    if pattern.chars().all(|each| each == '*') {
        return vec![if denies(effect) { "*" } else { EVERYTHING }.to_owned()];
    }
    match action {
        "read" | "edit" | "write" | "patch" => file(pattern, person),
        "external_directory" => {
            let folder = at_home(pattern, person);
            let folder = folder.trim_end_matches(['/', '\\']);
            vec![if folder.ends_with('*') { folder.to_owned() } else { format!("{folder}/*") }]
        }
        "webfetch" => website(pattern, effect),
        _ => vec![pattern.to_owned()],
    }
}

fn at_home(pattern: &str, person: Option<&Path>) -> String {
    match (pattern.strip_prefix("~/"), person) {
        (Some(rest), Some(person)) => format!("{}/{rest}", person.to_string_lossy().replace('\\', "/").trim_end_matches('/')),
        _ => pattern.to_owned(),
    }
}

/// An agent names a file by its whole path, or from its project's folder.
fn file(pattern: &str, person: Option<&Path>) -> Vec<String> {
    let mut pattern = at_home(pattern, person);
    if pattern.ends_with('/') {
        pattern.push('*');
    }
    let whole = pattern.starts_with(['*', '/', '\\']) || pattern.get(1..2) == Some(":");
    let mut named = vec![pattern.clone()];
    if !whole {
        named.push(format!("*/{pattern}"));
    }
    if cfg!(windows) {
        named.extend(named.clone().iter().filter(|each| each.contains('/')).map(|each| each.replace('/', "\\")));
    }
    named
}

/// An agent names a page by its address, or its site alone. A site is its own subdomains too, but
/// what's allowed is only `www`: another site's address can have this one's name further on.
fn website(pattern: &str, effect: &str) -> Vec<String> {
    let site = pattern.split_once("://").map_or(pattern, |(_, rest)| rest).trim_end_matches('/');
    if site.contains('*') || !site.contains('.') && !site.starts_with("localhost") {
        return vec![pattern.to_owned()];
    }
    [site.to_owned(), format!("{}.{site}", if effect == "allow" { "www" } else { "*" })].iter().flat_map(|site| {
        ["", "http://", "https://"].into_iter().flat_map(move |start| ["", "/*", ":*"].map(|rest| format!("{start}{site}{rest}")))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(rules: &[(&str, &str, &str)], action: &str, name: &str) -> Option<String> {
        super::says(rules.iter().copied(), Some(Path::new("/Users/sam")), action, name)
    }

    #[test]
    fn the_more_exact_rule_counts_and_never_allowed_over_all() {
        let rules = [("shell", "git push *", "ask"), ("shell", "git *", "allow"), ("shell", "npm test *", "allow"), ("shell", "npm *", "ask"), ("shell", "*--force*", "deny")];
        assert_eq!(says(&rules, "shell", "git push").as_deref(), Some("ask"));
        assert_eq!(says(&rules, "shell", "git push origin main").as_deref(), Some("ask"));
        assert_eq!(says(&rules, "shell", "git status").as_deref(), Some("allow"));
        assert_eq!(says(&rules, "shell", "npm test -- --watch").as_deref(), Some("allow"));
        assert_eq!(says(&rules, "shell", "npm publish").as_deref(), Some("ask"));
        assert_eq!(says(&rules, "shell", "git push --force").as_deref(), Some("deny"));
        assert_eq!(says(&rules, "shell", "make"), None);
    }

    #[test]
    fn a_file_counts_however_its_named() {
        let rules = [("read", "*.pem", "deny"), ("read", "id_rsa", "ask"), ("read", "~/.ssh/", "deny"), ("edit", "config/live.yml", "ask")];
        for name in ["key.pem", "/work/shop/certs/key.pem"] {
            assert_eq!(says(&rules, "read", name).as_deref(), Some("deny"), "{name}");
        }
        for name in ["id_rsa", "/work/id_rsa", "keys/id_rsa"] {
            assert_eq!(says(&rules, "read", name).as_deref(), Some("ask"), "{name}");
        }
        assert_eq!(says(&rules, "read", "/work/my_id_rsa"), None);
        assert_eq!(says(&rules, "read", "/Users/sam/.ssh/config").as_deref(), Some("deny"));
        for action in ["edit", "write", "patch"] {
            assert_eq!(says(&rules, action, "/work/shop/config/live.yml").as_deref(), Some("ask"), "{action}");
        }
    }

    #[test]
    fn a_website_counts_by_its_address_and_a_folder_with_what_is_in_it() {
        let rules = [("webfetch", "example.com", "deny"), ("webfetch", "https://docs.rs/serde/", "allow"), ("external_directory", "~/Documents", "allow")];
        for name in ["example.com", "https://example.com", "https://example.com/a", "http://www.example.com/a?b", "https://example.com:8443/a"] {
            assert_eq!(says(&rules, "webfetch", name).as_deref(), Some("deny"), "{name}");
        }
        assert_eq!(says(&rules, "webfetch", "https://notexample.com/a"), None);
        assert_eq!(says(&rules, "webfetch", "https://docs.rs/serde/latest").as_deref(), Some("allow"));
        assert_eq!(says(&rules, "webfetch", "https://docs.rs/tokio"), None);
        assert_eq!(says(&rules, "webfetch", "https://other.rs/?at=https://docs.rs/serde/latest"), None);
        assert_eq!(says(&rules, "external_directory", "/Users/sam/Documents/letters/*").as_deref(), Some("allow"));
        assert_eq!(says(&rules, "external_directory", "/Users/sam/Pictures/*"), None);
    }

    #[test]
    fn everything_is_told_from_the_modes_own_rule() {
        assert_eq!(held([("shell", "*", "ask"), ("webfetch", "*", "deny")], None).iter().map(|rule| (rule.resource.as_str(), rule.effect.as_str())).collect::<Vec<_>>(), [("**", "ask"), ("*", "deny")]);
    }
}
