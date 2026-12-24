//! Scope remembered permission decisions to the commands and files they cover.

use super::{Allowance, changes, covered, is_shell, shell};
use crate::session::PermissionAsk;
use std::path::Path;

pub fn remember(ask: &PermissionAsk) -> Allowance {
    Allowance {
        action: ask.action.clone(),
        patterns: save_patterns(ask),
    }
}

/// What `ask` is for, as a rule in Settings › Permissions would name it: for counting what's asked
/// most, in `directory`. Only a command's kind (`npm test *`), a website, a file or a folder: a whole
/// command or address can hold what's nobody's to keep. An ask that doesn't name what it's for
/// isn't counted: there's nothing to say of it.
pub(crate) fn kinds(ask: &PermissionAsk, directory: &Path) -> Vec<(String, String)> {
    const WORDS: usize = 4;
    let named = |action: &str, resources: Vec<String>| {
        let mut named: Vec<(String, String)> = Vec::new();
        for resource in resources {
            if !named.iter().any(|(_, each)| *each == resource) {
                named.push((action.to_owned(), resource));
            }
        }
        named
    };
    if is_shell(&ask.action) {
        // (An agent that names no command only says what it does, "Run the tests": no command starts so.)
        let command = |kind: &str| kind.split(' ').count() < WORDS && !kind.contains('*') && !kind.starts_with(|first: char| first.is_ascii_uppercase());
        let patterns: Vec<String> = save_patterns(ask).into_iter().filter(|pattern| pattern.strip_suffix(" *").is_some_and(command)).collect();
        // (Only what rules for its commands would stop: not `sudo npm test`, say, as `npm test`.)
        let stops = !ask.resources.is_empty() && ask.resources.iter().all(|line| covered(&patterns, "shell", line));
        return if stops { named("shell", patterns) } else { Vec::new() };
    }
    if changes(&ask.action) {
        // (One change is rarely of the file the last one was: it's all of them, or none.)
        return named("edit", vec!["*".into()]);
    }
    match ask.action.as_str() {
        "webfetch" => named("webfetch", ask.resources.iter().filter_map(|address| website(address)).collect()),
        "websearch" => named("websearch", vec!["*".into()]),
        // (Its folders, where it was asked for files in them.)
        "external_directory" => {
            let folders = if ask.save.is_empty() { &ask.resources } else { &ask.save };
            named("external_directory", folders.iter().map(|folder| folder.trim_end_matches('*').trim_end_matches(['/', '\\'])).filter(|folder| !folder.is_empty() && !folder.contains('*')).map(str::to_owned).collect())
        }
        "read" => named("read", ask.resources.iter().filter(|file| !file.is_empty() && !file.contains('*')).map(|file| {
            if file.starts_with("~/") { file.clone() } else { super::policy_name(&super::normalized(&directory.join(file))) }
        }).collect()),
        _ => Vec::new(),
    }
}

/// The site of an address, or named alone.
fn website(address: &str) -> Option<String> {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let site = rest.split(['/', '?', '#', '\\']).next()?;
    let site = site.rsplit('@').next()?;
    (!site.is_empty() && !site.contains(|each: char| each.is_whitespace() || each == '*')).then(|| site.to_ascii_lowercase())
}

pub fn covers(allowance: &Allowance, ask: &PermissionAsk) -> bool {
    (allowance.action == ask.action || changes(&allowance.action) && changes(&ask.action))
        && ask
            .resources
            .iter()
            .all(|resource| covered(&allowance.patterns, &ask.action, resource))
}

fn save_patterns(ask: &PermissionAsk) -> Vec<String> {
    if !ask.save.is_empty() {
        return ask.save.clone();
    }
    if changes(&ask.action) {
        return vec!["*".into()];
    }
    if !is_shell(&ask.action) {
        return ask.resources.clone();
    }

    let mut patterns = Vec::new();
    for line in &ask.resources {
        let line = line.trim();
        let commands = shell::commands(line);
        if !commands.known {
            push(&mut patterns, line.to_owned());
            continue;
        }
        let mut names = commands
            .parts()
            .iter()
            .map(String::as_str)
            .filter(|command| command.split_whitespace().next() != Some("cd"))
            .peekable();
        if names.peek().is_none() {
            push(&mut patterns, line.to_owned());
            continue;
        }
        let kinds = names.map(command_kind).collect::<Vec<_>>();
        if kinds.iter().any(Option::is_none) {
            push(&mut patterns, line.to_owned());
        }
        for kind in kinds.into_iter().flatten() {
            push(&mut patterns, format!("{kind} *"));
        }
    }
    patterns
}

fn push(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn command_kind(command: &str) -> Option<String> {
    let words = command.split_whitespace().collect::<Vec<_>>();
    let program = *words.first()?;
    if !program
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        || matches!(
            program,
            "sudo"
                | "doas"
                | "env"
                | "command"
                | "builtin"
                | "exec"
                | "nice"
                | "nohup"
                | "time"
                | "timeout"
                | "stdbuf"
                | "caffeinate"
        )
    {
        return None;
    }
    let count = if matches!(
        program,
        "git"
            | "npm"
            | "pnpm"
            | "yarn"
            | "bun"
            | "npx"
            | "bunx"
            | "pnpx"
            | "deno"
            | "docker"
            | "podman"
            | "kubectl"
            | "helm"
            | "cargo"
            | "go"
            | "gh"
            | "brew"
            | "make"
            | "swift"
            | "uv"
            | "pip"
            | "pip3"
            | "poetry"
            | "apt"
            | "apt-get"
            | "dnf"
            | "systemctl"
            | "terraform"
            | "rustup"
            | "gcloud"
            | "aws"
            | "az"
            | "xcrun"
            | "launchctl"
            | "tmux"
            | "composer"
            | "mvn"
            | "gradle"
            | "dotnet"
            | "mix"
            | "rails"
            | "bundle"
            | "conda"
            | "flutter"
            | "dart"
            | "turbo"
            | "nx"
            | "vercel"
            | "wrangler"
            | "firebase"
            | "supabase"
    ) {
        let verb = words.get(1).filter(|name| !name.starts_with('-'))?;
        if matches!(
            (program, *verb),
            (
                "npm" | "pnpm" | "yarn" | "bun" | "uv" | "poetry" | "cargo",
                "run"
            ) | (
                "docker",
                "compose" | "container" | "image" | "volume" | "network"
            ) | ("git", "remote" | "stash" | "worktree" | "submodule")
                | ("gh", "pr" | "issue" | "repo" | "run" | "release")
                | ("aws", "s3")
                | ("kubectl", "config")
                | ("npm", "exec")
                | ("uv", "pip")
        ) {
            words.get(2).filter(|name| !name.starts_with('-'))?;
            3
        } else {
            2
        }
    } else {
        1
    };
    Some(words[..count].join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{Effect, Rule};

    fn ask(action: &str, resources: &[&str], save: &[&str]) -> PermissionAsk {
        let own = |given: &[&str]| given.iter().map(|each| (*each).to_owned()).collect::<Vec<_>>();
        PermissionAsk {
            id: "ask".into(), tool_call_id: None, action: action.into(), resources: own(resources), save: own(save),
            message: None, metadata: Default::default(), already_weighed: false, unclassified: false,
        }
    }

    /// What's counted for an ask of `resources`, to be saved as `save`.
    fn counted(action: &str, resources: &[&str], save: &[&str]) -> Vec<(String, String)> {
        kinds(&ask(action, resources, save), Path::new("/work/web-shop"))
    }

    fn as_named(action: &str, resources: &[&str]) -> Vec<(String, String)> {
        resources.iter().map(|resource| (action.to_owned(), (*resource).to_owned())).collect()
    }

    /// One says a command in full with why, one only its site or what it's about to do.
    #[test]
    fn whats_asked_counts_the_same_however_much_its_agent_says() {
        let mut policy = crate::permissions::Policy::new("/work/web-shop".into(), Some(vec![]));
        policy.session_rules = vec![Rule::new("shell", "*", Effect::Ask), Rule::new("shell", "npm test *", Effect::Allow)];
        for (resources, save) in [(&["npm test -- --watch"][..], &[][..]), (&["cd site && npm test"], &[]), (&["npm test"], &["npm test *"])] {
            assert_eq!(counted("shell", resources, save), as_named("shell", &["npm test *"]), "{resources:?}");
            // (Stop Asking adds the rule for what's counted: it isn't asked again.)
            assert_eq!(crate::permissions::check(&policy, &ask("shell", resources, save), false, |_| false), None, "{resources:?}");
        }
        assert_eq!(counted("bash", &["git add . && git push", "git push"], &[]), as_named("shell", &["git add *", "git push *"]));
        for address in ["https://Docs.rs/serde/latest?token=hidden", "docs.rs", "http://sam:hidden@docs.rs#top"] {
            assert_eq!(counted("webfetch", &[address], &[]), as_named("webfetch", &["docs.rs"]), "{address}");
        }
        for file in ["src/one.ts", "/work/web-shop/src/two.ts", "*"] {
            for action in ["edit", "write", "patch"] {
                assert_eq!(counted(action, &[file, "src/three.ts"], &[]), as_named("edit", &["*"]));
            }
        }
        for file in [".env", "./.env", "/work/web-shop/.env"] {
            assert_eq!(counted("read", &[file], &[]), as_named("read", &["/work/web-shop/.env"]), "{file}");
        }
        for (resources, save) in [(&["/srv/data/one.csv"][..], &["/srv/data/*"][..]), (&["/srv/data/*"], &[]), (&["/srv/data/"], &[])] {
            assert_eq!(counted("external_directory", resources, save), as_named("external_directory", &["/srv/data"]), "{resources:?}");
        }
        assert_eq!(counted("websearch", &["what somebody looks for"], &[]), as_named("websearch", &["*"]));
    }

    #[test]
    fn an_ask_that_names_nothing_isnt_counted_as_something_else() {
        for (action, resource) in [("shell", "*"), ("shell", "Run the tests"), ("shell", "FOO=hidden npm test"), ("webfetch", "the network"), ("webfetch", "*"), ("read", "*"), ("external_directory", "*"), ("mcp__shop__orders", "*")] {
            assert_eq!(counted(action, &[resource], &[]), [], "{action} {resource}");
        }
    }
}
