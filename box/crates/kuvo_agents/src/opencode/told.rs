//! What Kuvo's OpenCode server is started with, however much there is of it.
//!
//! OpenCode takes settings that stand over a person's and a project's own in one environment
//! variable (`OPENCODE_CONFIG_CONTENT`), and in no other way: a file it's given ranks below the
//! project's. Linux allows 131,072 bytes for one variable, Windows 32,767 characters. So what
//! can grow without end isn't in it:
//!
//! - **Your rules.** OpenCode is told what's never allowed, last, as it goes by the last rule that
//!   fits. What's allowed of what it always asks about (`super::ASKS`) is the box's to say when it
//!   asks: told of it too, OpenCode did unasked what another rule never allows.
//! - **A subagent's instructions.** Each is a file of its own that the settings name (`{file:…}`),
//!   which OpenCode reads again for every folder it opens. So they stay for as long as the server runs.

use std::{collections::BTreeMap, fs, io, path::Path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The files with subagents' instructions, beside the server's record.
const TEXTS: &str = "texts";
/// How long the settings may be before the rules the box answers by anyway are left to it: well
/// under what one variable holds, with room for the rest of them.
const ROOM: usize = if cfg!(windows) { 24_000 } else { 96_000 };

/// `config` as the server is given it: its rules between two of `mark` (`withheld`), and its
/// subagents' instructions in files in `folder`.
pub(super) fn settings(config: Value, folder: &Path, mark: &str) -> io::Result<String> {
    within(config, folder, mark, ROOM)
}

fn within(mut config: Value, folder: &Path, mark: &str, room: usize) -> io::Result<String> {
    texts_in_files(&mut config, folder)?;
    let rules = config.get("permissions").and_then(Value::as_array).map(|rules| told(rules)).unwrap_or_default();
    subagents_ask(&mut config, &rules);
    let marked = |rules: &[Value]| {
        let mark = super::withheld::marked(mark);
        std::iter::once(&mark).chain(rules).chain([&mark]).cloned().collect::<Value>()
    };
    config["permissions"] = marked(&rules);
    let whole = config.to_string();
    if whole.len() <= room {
        return Ok(whole);
    }
    config["permissions"] = marked(&shortest(&rules));
    Ok(config.to_string())
}

/// What tells your rules from others, none where you have none.
pub(super) fn fingerprint(rules: &Value) -> Option<String> {
    let rules = rules.as_array().filter(|rules| !rules.is_empty())?;
    Some(hex::encode(&Sha256::digest(json!(rules).to_string())[..8]))
}

fn everything(rule: &Value) -> bool {
    rule["resource"].as_str().is_some_and(|resource| !resource.is_empty() && resource.bytes().all(|each| each == b'*'))
}

/// Whether OpenCode asks before every use of it, whatever the rules (`super::ASKS`).
fn asked_anyway(rule: &Value) -> bool {
    super::ASKS.iter().any(|(action, _)| rule["action"] == *action)
}

/// Your rules as OpenCode is told them. Its last matching one counts, so what's never allowed comes last.
fn told(rules: &[Value]) -> Vec<Value> {
    let effect = |rule: &Value| rule["effect"].as_str().unwrap_or_default().to_owned();
    let (denied, others): (Vec<&Value>, Vec<&Value>) = rules.iter().partition(|rule| kuvo_store::agent_rules::denies(&effect(rule)));
    let allows = |rule: &Value| effect(rule) == "allow" && !super::ASKS.iter().any(|(action, _)| is_for(rule, action));
    others.into_iter().filter(|rule| allows(rule) || effect(rule) == "ask" && !asked_anyway(rule)).cloned()
        .chain(denied.into_iter().map(|rule| json!({"action": rule["action"], "resource": rule["resource"], "effect": "deny"})))
        .collect()
}

/// The same without what's allowed, and what the box says no to when it's asked: before what OpenCode
/// always asks about, and before every file it reads, where a rule is for some of them.
fn shortest(told: &[Value]) -> Vec<Value> {
    let held = || told.iter().filter(|rule| rule["effect"] != "allow");
    let reads = held().any(|rule| rule["action"] == "read" && !everything(rule));
    reads.then(|| json!({"action": "read", "resource": "*", "effect": "ask"})).into_iter()
        .chain(held().filter(|rule| everything(rule) || !asked_anyway(rule) && rule["action"] != "read").cloned())
        .collect()
}

/// A subagent's own rules come after yours in OpenCode: where one allows some of what a rule of yours
/// never does, the box is asked, which knows all a command runs. (It doesn't know this rule: what
/// it can't refuse is asked of you, as in the conversation itself.)
fn subagents_ask(config: &mut Value, told: &[Value]) {
    let never: Vec<Vec<(&str, &str)>> = super::ASKS.iter().map(|(action, _)| {
        told.iter().filter(|rule| rule["effect"] == "deny" && is_for(rule, action)).filter_map(|rule| Some((*action, rule["resource"].as_str()?))).collect()
    }).collect();
    for agent in config.get_mut("agents").and_then(Value::as_object_mut).into_iter().flat_map(|agents| agents.values_mut()) {
        let Some(rules) = agent.get_mut("permissions").and_then(Value::as_array_mut) else { continue };
        *rules = std::mem::take(rules).into_iter().flat_map(|rule| {
            let asks: Vec<Value> = never.iter().flatten()
                .filter(|(action, resource)| rule["effect"] == "allow" && is_for(&rule, action) && rule["resource"].as_str().is_none_or(|allowed| kuvo_store::agent_rules::meet(allowed, resource)))
                .map(|(action, _)| *action).collect::<std::collections::BTreeSet<_>>().into_iter()
                .map(|action| json!({"action": action, "resource": rule["resource"], "effect": "ask"})).collect();
            std::iter::once(rule).chain(asks)
        }).collect();
    }
}

/// Whether `rule` is for what OpenCode asks about as `action`. (Files are changed as `edit`, however
/// they're changed, and commands run as `shell`.)
fn is_for(rule: &Value, action: &str) -> bool {
    let kind = |action: &str| match action {
        "write" | "patch" => "edit",
        "bash" => "shell",
        _ => action,
    }.to_owned();
    rule["action"].as_str().is_some_and(|named| kind(named) == kind(action) || crate::permissions::matches_glob(named, action))
}

/// Puts each subagent's longer texts in a file of their own.
fn texts_in_files(config: &mut Value, folder: &Path) -> io::Result<()> {
    let mut files = BTreeMap::new();
    for agent in config.get_mut("agents").and_then(Value::as_object_mut).into_iter().flat_map(|agents| agents.values_mut()) {
        for field in ["system", "description"] {
            let Some(text) = agent.get(field).and_then(Value::as_str) else { continue };
            let name = hex::encode(&Sha256::digest(text)[..8]);
            let Some(reference) = reference(&folder.join(TEXTS).join(&name)) else { return Ok(()) };
            if text.len() <= reference.len() || !same_from_a_file(text) {
                continue;
            }
            files.insert(name, text.to_owned());
            agent[field] = reference.into();
        }
    }
    if files.is_empty() {
        return Ok(());
    }
    let folder = folder.join(TEXTS);
    kuvo_store::files::private_folder(&folder)?;
    for (name, text) in files {
        // (Made again with every server: a power cut ends that too.)
        kuvo_store::files::write_atomic_unflushed(&folder.join(name), text.as_bytes())?;
    }
    Ok(())
}

/// How the settings name a file, none where its path can't stand in them.
fn reference(file: &Path) -> Option<String> {
    let path = file.to_str()?;
    let path = if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() };
    (!path.contains(['{', '}', '"', '\\', '?']) && !path.contains(char::is_control)).then(|| format!("{{file:{path}}}"))
}

/// Whether OpenCode has the same text from a file: it leaves out the space around one, and doesn't
/// look for the files and variables it names.
fn same_from_a_file(text: &str) -> bool {
    let edge = |each: char| each.is_whitespace() || each == '\u{feff}';
    !text.starts_with(edge) && !text.ends_with(edge) && !text.contains("{file:") && !text.contains("{env:")
}

/// Its files go with the server whose record is in `folder`.
pub(super) fn forget(folder: &Path) {
    if let Err(error) = fs::remove_dir_all(folder.join(TEXTS))
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("The instructions kept for Kuvo's OpenCode server couldn't be removed: {error}");
    }
}

/// Whether a program couldn't start because its settings are more than the system passes on.
pub(super) fn too_long(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ArgumentListTooLong || cfg!(windows) && error.raw_os_error() == Some(206)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(action: &str, resource: &str, effect: &str) -> Value {
        json!({"action": action, "resource": resource, "effect": effect})
    }

    /// `text` with the files it names, as OpenCode reads its settings.
    fn read(text: &str) -> Value {
        let mut whole = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("{file:") {
            let (path, after) = after.split_once('}').unwrap();
            let kept = fs::read_to_string(path).unwrap();
            let kept = json!(kept.trim()).to_string();
            whole.push_str(before);
            whole.push_str(&kept[1..kept.len() - 1]);
            rest = after;
        }
        whole.push_str(rest);
        serde_json::from_str(&whole).unwrap()
    }

    /// Linux's and Windows's limit for one variable, with 5,000 rules of every kind and 100
    /// subagents of 8 KB: it fits, and says the same of the subagents.
    #[test]
    fn thousands_of_rules_and_long_subagents_fit_one_variable() {
        for (room, limit) in [(24_000, 32_767), (96_000, 131_071)] {
            let home = tempfile::tempdir().unwrap();
            let folder = home.path().join("run/agents/opencode");
            let rules: Vec<Value> = (0..5000).map(|at| match at % 5 {
                0 => rule("shell", &format!("rm -rf /srv/part-{at}/*"), "deny"),
                1 => rule("read", &format!("~/keys/part-{at}/*.pem"), "deny"),
                2 => rule("shell", &format!("git push origin part-{at} *"), "ask"),
                3 => rule("webfetch", &format!("part-{at}.example.com"), "allow"),
                _ => rule("shell", &format!("npm run build-part-{at} --workspace web *"), "allow"),
            }).chain([rule("shell", "*", "allow"), rule("skill", "release", "deny"), rule("webfetch", "*", "deny")]).collect();
            let agents: serde_json::Map<String, Value> = (0..100).map(|at| {
                let system = format!("You are number {at}.\n{}", "Say \"what\" you found in C:\\work.\n".repeat(240));
                (format!("helper-{at}"), json!({"description": format!("Looks up part {at}, and says what it found there"), "mode": "subagent", "system": system.trim()}))
            }).collect();
            let config = json!({"permission": {"shell": "ask"}, "permissions": rules, "agents": agents});
            let told = within(config, &folder, "kuvo_1", room).unwrap();
            assert!("OPENCODE_CONFIG_CONTENT=".len() + told.encode_utf16().count() < limit, "{} characters", told.len());
            let read = read(&told);
            assert_eq!(read["agents"], json!(agents));
            let told = read["permissions"].as_array().unwrap();
            assert_eq!(told, &[rule("kuvo_1", "*", "ask"), rule("read", "*", "ask"), rule("skill", "release", "deny"), rule("webfetch", "*", "deny"), rule("kuvo_1", "*", "ask")]);
            forget(&folder);
            assert!(!folder.join(TEXTS).exists());
        }
    }

    /// OpenCode goes by the last rule that fits: what's never allowed is last, and what's allowed of
    /// what it always asks about isn't told.
    #[test]
    fn it_is_told_what_is_never_allowed_and_what_to_ask_about() {
        let rules = [
            rule("shell", "git push --force*", "deny"),
            rule("read", "*.pem", "never-of-a-newer-kuvo"),
            rule("shell", "git push *", "allow"),
            rule("shell", "git *", "ask"),
            rule("new_tool", "*", "ask"),
            rule("*", "*", "allow"),
            rule("shell *", "*", "allow"),
            rule("new_tool", "looks", "allow"),
        ];
        assert_eq!(told(&rules), [rule("new_tool", "*", "ask"), rule("new_tool", "looks", "allow"), rule("shell", "git push --force*", "deny"), rule("read", "*.pem", "deny")]);
    }

    /// OpenCode puts a subagent's own rules after yours: they allow it nothing you never allow.
    #[test]
    fn a_subagent_is_asked_about_what_you_never_allow_some_of() {
        let home = tempfile::tempdir().unwrap();
        let of = |rules: &[Value], own: Value| {
            let config = json!({"permissions": rules, "agents": {"helper": {"permissions": [own]}}});
            let told: Value = serde_json::from_str(&within(config, home.path(), "kuvo_1", ROOM).unwrap()).unwrap();
            told["agents"]["helper"]["permissions"].clone()
        };
        let never = [rule("shell", "rm *", "deny")];
        let all = rule("*", "*", "allow");
        assert_eq!(of(&never, all.clone()), json!([all, rule("bash", "*", "ask"), rule("shell", "*", "ask")]));
        let edits = rule("edit", "*", "allow");
        assert_eq!(of(&never, edits.clone()), json!([edits]));
        let looks = rule("shell", "git diff *", "allow");
        assert_eq!(of(&never, looks.clone()), json!([looks]));
        assert_eq!(of(&[rule("shell", "rm *", "ask")], all.clone()), json!([all]));
    }

    /// What OpenCode would read otherwise from a file stays in the settings themselves.
    #[test]
    fn a_text_that_names_a_file_or_a_variable_stays_as_it_is() {
        let home = tempfile::tempdir().unwrap();
        let long = "words ".repeat(100);
        for text in [format!("{long}{{file:/notes.md}}"), format!("{long}{{env:NAME}}"), long.clone(), "Short.".into()] {
            let config = json!({"agents": {"helper": {"system": text}}});
            let told: Value = serde_json::from_str(&within(config.clone(), home.path(), "kuvo_1", ROOM).unwrap()).unwrap();
            assert_eq!(told["agents"], config["agents"]);
        }
        assert!(!home.path().join(TEXTS).exists());
    }
}
