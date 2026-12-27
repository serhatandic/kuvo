//! What there is to do first on the stand-in's computer (`kuvo/first-jobs`), as a box words it: up to
//! three jobs in projects of its own, each for an agent that's signed in there or on its way, then
//! other ways to begin. All made up.

use serde_json::{Value, json};

use super::HOME;

const HOUR: f64 = 60. * 60_000.;
const DAY: f64 = 24. * HOUR;

/// Who a job goes to where the agent that last worked there can't take it.
const FIRST_ASKED: [&str; 5] = ["codex-cli", "claude-code", "cursor", "antigravity", "opencode-agent"];

/// The answer with the first `found` of its three jobs. `agents`: its coding agents' accounts, as it
/// lists them (each with its `name`); `coming`: those of them being installed.
pub fn answer(found: usize, agents: &[Value], coming: &[String], now: f64) -> Value {
    let ready = |id: &str| agents.iter().find(|agent| agent["id"] == id && agent["state"] == "signedIn");
    let comes = |id: &str| agents.iter().find(|agent| agent["id"] == id && coming.iter().any(|each| each == id));
    let picked = |last: &str| ready(last).or_else(|| FIRST_ASKED.iter().find_map(|id| ready(id))).or_else(|| FIRST_ASKED.iter().find_map(|id| comes(id)));
    let ago = |ms: f64| (now - ms) as u64;
    let job = |kind: &str, last: &str, project: &str, title: &str, fact: &str, message: &dyn Fn(&str, Option<&str>) -> String| {
        let agent = picked(last);
        let who = agent.and_then(|agent| agent["name"].as_str());
        let mut job = json!({
            "id": format!("{kind}:{HOME}/Projects/{project}"), "kind": kind, "title": title, "fact": fact,
            "on": who.map_or_else(|| project.to_owned(), |who| format!("{who} in {project}")),
            "project": format!("{HOME}/Projects/{project}"), "message": message(&format!("~/Projects/{project}"), who),
        });
        if let Some(agent) = agent {
            job["agent"] = agent["id"].clone();
            job["service"] = agent["service"].clone();
        }
        job
    };
    let commits = |lines: &[(&str, f64)]| lines.iter().map(|(words, ms)| json!({ "words": words, "at": ago(*ms) })).collect::<Value>();

    let mut changes = job("changes", "codex-cli", "payments-api", "Check my changes", "9 files changed, not committed", &|place, who| {
        format!("Go over my uncommitted changes in {place}{} and tell me what’s missing. Don’t change anything yet.", who.map_or_else(String::new, |who| format!(" with {who}")))
    });
    changes["files"] = json!([
        { "name": "refunds.ts", "added": 42, "removed": 8 }, { "name": "refunds.test.ts", "added": 61 }, { "name": "ledger.ts", "added": 17, "removed": 3 }, { "name": "webhooks.ts", "added": 9, "removed": 4 },
    ]);
    let mut merge = job("merge", "claude-code", "web", "Is checkout-v2 ready to merge?", "3 commits ahead of main", &|place, who| {
        format!("Is checkout-v2 in {place} ready to merge?{} Don’t change anything yet.", who.map_or_else(String::new, |who| format!(" Have {who} look it over.")))
    });
    merge["commits"] = commits(&[("One page instead of three", 5. * HOUR), ("Keep the cart when signing in", DAY), ("Show the total with tax", 2. * DAY)]);
    let mut left = job("left", "claude-code", "infra", "Where did I leave off?", "Nothing since October 9", &|place, who| {
        format!("Where did I leave off in {place}?{} Don’t change anything yet.", who.map_or_else(String::new, |who| format!(" Have {who} look.")))
    });
    left["commits"] = commits(&[("Move the runner to ARM", 35. * DAY), ("Try a smaller cache", 36. * DAY), ("Pin the action versions", 36. * DAY)]);

    let folder = json!({
        "id": "folder", "kind": "folder", "title": "Choose a folder", "on": "A project that’s on this Mac", "fact": "Or drop one on this window",
        "message": "Take a look at {folder} and tell me what’s there and where we could start. Don’t change anything yet.",
    });
    let clone = json!({
        "id": "clone", "kind": "clone", "title": "Clone a repository", "on": "One that’s online", "fact": "From GitHub, GitLab or anywhere",
        "begins": "Clone this repository and tell me what’s in it: ",
    });
    let new = json!({
        "id": "new", "kind": "new", "title": "Start something new", "on": "In an empty folder", "fact": "Tell me what it should do",
        "ideas": ["A page that shows my runs", "A script that sorts my photos", "A small game for the kids"],
        "begins": "Start something new in an empty folder: ",
    });
    let (line, others) = match found {
        0 => ("I didn’t find a project on this Mac yet. Where’s your code?", vec![folder, clone, new]),
        1 => ("From your projects on this Mac. Nothing is changed until you say so.", vec![folder, new]),
        2 => ("From your projects on this Mac. Nothing is changed until you say so.", vec![folder]),
        _ if picked("").is_none() => ("From your projects on this Mac. Pick one, and I’ll ask which agent should do it.", Vec::new()),
        _ => ("From your projects on this Mac. These only read, nothing is changed.", Vec::new()),
    };
    let jobs: Vec<Value> = [changes, merge, left].into_iter().take(found).chain(others).collect();
    json!({ "line": line, "found": found.min(3), "jobs": jobs })
}
