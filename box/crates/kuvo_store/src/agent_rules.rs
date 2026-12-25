//! Your own rules for what agents ask (`permissions` in a computer's settings), as a session keeps
//! them: they hold in every mode. Never beats asking, and asking beats allowing, unless what's
//! allowed lies wholly within what's asked about: then it's the exception. Each is spelled the ways
//! an agent names the same command, file or website, and put so that the last one that matches
//! counts, which is how Kuvo and every agent that takes rules itself read them.

mod patterns;

use std::path::Path;

use patterns::{shared, within};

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
    let mut rules: Vec<Own> = rules.into_iter().map(|rule| Own::of(rule, person)).collect();
    let exact = |pattern: &str| pattern.chars().filter(|each| !matches!(each, '*' | '?')).count();
    rules.sort_by_key(|rule| exact(rule.resource));
    let asked: Vec<&Own> = rules.iter().filter(|rule| rule.effect == "ask").collect();
    let mut allowed: Vec<(usize, &Own)> = rules.iter().filter(|rule| rule.effect == "allow").map(|rule| (asked.iter().filter(|ask| rule.is_exception_to(ask)).count(), rule)).collect();
    // What's an exception to all that asks about a thing is one to more than any other rule that
    // allows it, so it comes after those, and after what they leave asked.
    allowed.sort_by_key(|(exceptions, _)| *exceptions);

    let mut held: Vec<Rule> = asked.iter().flat_map(|rule| rule.all()).collect();
    for (_, rule) in allowed {
        held.extend(rule.all());
        let mut still = Vec::new();
        for ask in asked.iter().filter(|ask| !rule.is_exception_to(ask)) {
            for each in rule.still_asked(ask) {
                if !still.contains(&each) {
                    still.push(each);
                }
            }
        }
        held.extend(still);
    }
    held.extend(rules.iter().filter(|rule| denies(rule.effect)).flat_map(Own::all));
    for rule in held.iter_mut().filter(|rule| rule.action == "external_directory" && rule.effect == "allow") {
        if !rule.resource.ends_with("**") {
            rule.resource.push('*');
        }
    }
    held
}

/// Whether `resource`, a folder a session's rules allow, is there by one of your own rules. They end
/// in `**` (the same as `*` to every agent); a session's own folders, as its project's, in `*`.
pub fn is_yours(resource: &str) -> bool {
    resource.ends_with("**")
}

/// What `rules` come to for one thing an agent asks by `name`; none: no rule is for it.
pub fn says<'a>(rules: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>, person: Option<&Path>, action: &str, name: &str) -> Option<String> {
    said(&held(rules, person), person, action, name).map(str::to_owned)
}

/// The same, of rules as they're `held`.
pub fn said<'a>(held: &'a [Rule], person: Option<&Path>, action: &str, name: &str) -> Option<&'a str> {
    let name = at_home(name, person);
    held.iter().rev().find(|rule| crate::skills::matches_glob(&rule.action, action) && crate::skills::matches_glob(&rule.resource, &name)).map(|rule| rule.effect.as_str())
}

/// Whether an allowed `one` (an action and what of it) is an exception to what's asked about by `ask`.
pub fn is_exception(one: (&str, &str), ask: (&str, &str), person: Option<&Path>) -> bool {
    Own::of((one.0, one.1, "allow"), person).is_exception_to(&Own::of((ask.0, ask.1, "ask"), person))
}

/// Whether some thing may be both `one`'s and `other`'s, two patterns. Yes where it can't be told.
pub fn meet(one: &str, other: &str) -> bool {
    shared(one, other).is_none_or(|both| !both.is_empty())
}

/// Which of `rules` to keep of a Kuvo where only their order counted: not one that allows what a
/// later one asked about, which never counted there and would be an exception here.
pub fn counted_in_order(rules: &[(&str, &str, &str)], person: Option<&Path>) -> Vec<bool> {
    let own: Vec<Own> = rules.iter().map(|rule| Own::of(*rule, person)).collect();
    own.iter().enumerate().map(|(at, rule)| rule.effect != "allow" || !own[at + 1..].iter().any(|later| later.effect == "ask" && rule.is_exception_to(later))).collect()
}

/// One of your rules, with the ways it's spelled.
struct Own<'a> {
    actions: Vec<&'a str>,
    resource: &'a str,
    effect: &'a str,
    spelled: Vec<String>,
    /// Whether it's for a website by its name.
    site: bool,
}

impl<'a> Own<'a> {
    fn of((action, resource, effect): (&'a str, &'a str, &'a str), person: Option<&Path>) -> Self {
        Self {
            actions: if action == "edit" { vec!["edit", "write", "patch"] } else { vec![action] },
            resource,
            effect,
            spelled: spelled(action, resource, effect, person),
            site: action == "webfetch" && site(resource).is_some(),
        }
    }

    fn all(&self) -> impl Iterator<Item = Rule> {
        self.spelled.iter().flat_map(|resource| self.actions.iter().map(|action| Rule { action: (*action).to_owned(), resource: resource.clone(), effect: self.effect.to_owned() }))
    }

    /// Whether all it's for is `wide`'s too, however either is spelled. No where it can't be told.
    fn within(&self, wide: &Self) -> bool {
        self.actions.iter().all(|action| wide.actions.iter().any(|each| within(action, each)))
            && self.spelled.iter().all(|pattern| wide.spelled.iter().any(|each| within(pattern, each)))
    }

    fn is_exception_to(&self, ask: &Self) -> bool {
        self.within(ask) && !ask.within(self)
    }

    /// What it allows that `ask` asks about.
    fn still_asked(&self, ask: &Self) -> Vec<Rule> {
        let mut still = Vec::new();
        for (one, other) in self.actions.iter().flat_map(|one| ask.actions.iter().map(move |other| (one, other))) {
            for action in shared(one, other).unwrap_or_else(|| vec![(*other).to_owned()]) {
                for (allowed, asked) in self.spelled.iter().flat_map(|one| ask.spelled.iter().map(move |other| (one, other))) {
                    let both = shared(allowed, asked).unwrap_or_else(|| vec![asked.clone()]);
                    // (A site's name further on in another's address isn't that site.)
                    let both = both.into_iter().filter(|both| !(self.site && ask.site) || within(host(both), host(asked)));
                    still.extend(both.map(|both| {
                        let resource = if both.chars().all(|each| each == '*') { EVERYTHING.to_owned() } else { both };
                        Rule { action: action.clone(), resource, effect: ask.effect.to_owned() }
                    }));
                }
            }
        }
        still
    }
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
    let Some(site) = site(pattern) else { return vec![pattern.to_owned()] };
    [site.to_owned(), format!("{}.{site}", if effect == "allow" { "www" } else { "*" })].iter().flat_map(|site| {
        ["", "http://", "https://"].into_iter().flat_map(move |start| ["", "/*", ":*"].map(|rest| format!("{start}{site}{rest}")))
    }).collect()
}

/// The site `pattern` names, with where in it.
fn site(pattern: &str) -> Option<&str> {
    let site = pattern.split_once("://").map_or(pattern, |(_, rest)| rest).trim_end_matches('/');
    (!site.contains('*') && (site.contains('.') || site.starts_with("localhost"))).then_some(site)
}

/// The host of an address, or of a pattern for some.
fn host(address: &str) -> &str {
    let rest = ["http://", "https://"].iter().find_map(|start| address.strip_prefix(start)).unwrap_or(address);
    rest.split(['/', ':']).next().unwrap_or(rest)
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
    fn asking_beats_allowing_unless_the_allowed_is_wholly_within_whats_asked() {
        let rules = [("shell", "*--force*", "ask"), ("shell", "git push *", "allow"), ("shell", "npm *", "ask"), ("shell", "npm run *", "allow"), ("shell", "npm run deploy *", "ask")];
        for (name, effect) in [
            ("git push", "allow"), ("git push origin main", "allow"), ("git push --force", "ask"), ("git push origin --force main", "ask"),
            ("npm install", "ask"), ("npm run test", "allow"), ("npm run", "allow"), ("npm run deploy", "ask"), ("npm run deploy --now", "ask"), ("npm run test --force", "ask"),
        ] {
            assert_eq!(says(&rules, "shell", name).as_deref(), Some(effect), "{name}");
            let turned: Vec<_> = rules.iter().rev().copied().collect();
            assert_eq!(says(&turned, "shell", name).as_deref(), Some(effect), "{name}, however they're ordered");
        }
        // The same thing asked and allowed, or wildcards that can't be told apart: it asks.
        assert_eq!(says(&[("shell", "make *", "ask"), ("shell", "make *", "allow")], "shell", "make all").as_deref(), Some("ask"));
        assert_eq!(says(&[("shell", "make ?*", "ask"), ("shell", "make a*", "allow")], "shell", "make all").as_deref(), Some("ask"));
        // One that asks about everything leaves what's named allowed.
        assert_eq!(says(&[("shell", "npm test *", "allow"), ("shell", "*", "ask")], "shell", "npm test").as_deref(), Some("allow"));
        assert_eq!(says(&[("shell", "git push *", "ask"), ("shell", "*", "allow")], "shell", "git push").as_deref(), Some("ask"));
        // Never beats both.
        assert_eq!(says(&[("shell", "git *", "deny"), ("shell", "git status", "allow"), ("shell", "git status *", "ask")], "shell", "git status").as_deref(), Some("deny"));
    }

    #[test]
    fn asking_beats_allowing_for_files_folders_and_websites_too() {
        let rules = [("edit", "src/", "allow"), ("edit", "*.lock", "ask"), ("read", "~/notes/", "allow"), ("read", "private/", "ask")];
        for action in ["edit", "write", "patch"] {
            for (name, effect) in [("src/a.rs", "allow"), ("/work/src/a.rs", "allow"), ("src/deep/npm.lock", "ask"), ("/work/src/npm.lock", "ask")] {
                assert_eq!(says(&rules, action, name).as_deref(), Some(effect), "{action} {name}");
            }
        }
        assert_eq!(says(&rules, "read", "/Users/sam/notes/a.md").as_deref(), Some("allow"));
        assert_eq!(says(&rules, "read", "/Users/sam/notes/private/a.md").as_deref(), Some("ask"));
        let folders = [("external_directory", "~/Documents", "ask"), ("external_directory", "~/Documents/letters", "allow")];
        assert_eq!(says(&folders, "external_directory", "/Users/sam/Documents/letters/*").as_deref(), Some("allow"));
        assert_eq!(says(&folders, "external_directory", "/Users/sam/Documents/taxes/*").as_deref(), Some("ask"));
        let sites = [("webfetch", "example.com", "ask"), ("webfetch", "docs.example.com", "allow"), ("webfetch", "shop.test", "allow"), ("webfetch", "shop.test/admin", "ask"), ("webfetch", "www.pay.test", "ask"), ("webfetch", "pay.test", "allow")];
        for (name, effect) in [
            ("https://example.com/a", "ask"), ("https://docs.example.com/a", "allow"), ("https://www.docs.example.com", "allow"), ("https://shop.test/a", "allow"),
            ("https://shop.test/admin/users", "ask"), ("https://shop.test/?from=a.example.com/b", "allow"), ("https://pay.test/a", "allow"), ("https://www.pay.test/a", "ask"),
        ] {
            assert_eq!(says(&sites, "webfetch", name).as_deref(), Some(effect), "{name}");
        }
        assert!(held(sites, None).len() < 160, "{}", held(sites, None).len());
    }

    /// Every small set of patterns: what the list says is what the rules mean.
    #[test]
    fn the_list_says_what_the_rules_mean() {
        let patterns = ["*", "a*", "*b", "a", "a b", "a *", "*b*", "a*b", "?", "a?", "* b", "*a*b*", "b *", "?b*"];
        let mut names = vec![String::new()];
        for _ in 0..4 {
            names.extend(names.clone().iter().flat_map(|name| ["a", "b", " "].map(|next| format!("{name}{next}"))));
        }
        names.sort();
        names.dedup();
        let matches = crate::skills::matches_glob;
        let mut all_within = std::collections::HashSet::new();
        for one in patterns {
            all_within.extend(patterns.iter().filter(|wide| **wide != one && names.iter().all(|name| !matches(one, name) || matches(wide, name))).map(|wide| (one, *wide)));
        }
        for one in patterns { for two in patterns { for three in patterns {
            for effects in [["allow", "ask", "ask"], ["allow", "allow", "ask"], ["allow", "ask", "deny"]] {
                let rules = [("shell", one, effects[0]), ("shell", two, effects[1]), ("shell", three, effects[2])];
                let list = held(rules, None);
                for name in &names {
                    let on: Vec<_> = rules.iter().filter(|(_, pattern, _)| matches(pattern, name)).collect();
                    let within = |allowed: &str| on.iter().filter(|(.., effect)| *effect == "ask").all(|(_, asked, _)| all_within.contains(&(allowed, *asked)));
                    let got = list.iter().rev().find(|rule| matches(&rule.resource, name)).map(|rule| rule.effect.as_str());
                    if on.iter().any(|(.., effect)| *effect == "deny") {
                        assert_eq!(got, Some("deny"), "{rules:?} on {name:?}");
                    } else if on.is_empty() {
                        assert_eq!(got, None, "{rules:?} on {name:?}");
                    } else if got == Some("allow") {
                        assert!(on.iter().any(|(_, allowed, effect)| *effect == "allow" && within(allowed)), "{rules:?} lets {name:?} go");
                    } else {
                        assert_eq!(got, Some("ask"), "{rules:?} on {name:?}");
                        assert!(on.iter().any(|(.., effect)| *effect == "ask"), "{rules:?} asks about {name:?}");
                    }
                }
            }
        } } }
    }

    #[test]
    fn what_a_later_rule_asked_about_isnt_brought_as_an_exception() {
        let rules = [("shell", "git push *", "allow"), ("shell", "git *", "ask"), ("shell", "git status *", "allow"), ("shell", "npm *", "allow"), ("shell", "*--force*", "ask"), ("read", "~/notes/", "deny")];
        assert_eq!(counted_in_order(&rules, None), [false, true, true, true, true, true]);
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
