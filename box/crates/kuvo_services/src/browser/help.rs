//! Read-only help for the release embedded in this executable. No network, model
//! call, or UI is needed to search the corpus. The calling agent puts the
//! evidence in conversational words; the app map takes precedence over prose.
use http::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::OnceLock, time::Duration};
use tokio_util::sync::CancellationToken;

use super::tools::ToolServer;

pub(super) const INSTRUCTION: &str = "When the user asks how to use Kuvo itself (a setting, a button, bots, computers, or a shortcut), call kuvo_help with their question before answering (use English search terms for the English app labels, and reply in their language). Specify the desktop platform when known; the agent's computer might not be the one showing the app. Use the versioned app paths and setup facts it returns, not the website or guesses. Only give navigation labels verified by the map; the guide may describe older locations, so never use guide-only labels as steps. If the version or setup is unknown, or the evidence is incomplete, say so rather than inventing steps.";

pub(super) fn definition() -> Value {
    json!({
        "name": "kuvo_help",
        "description": "Find how to use Kuvo: exact app paths, offline guide excerpts and relevant setup facts. Read-only; does not open or change anything.",
        "inputSchema": {"type":"object", "required":["question"], "properties":{
            "question":{"type":"string","description":"The user's question about using Kuvo."},
            "platform":{"type":"string","enum":["mac","linux","windows"],"description":"Operating system of the desktop app the user is asking about, if known."},
            "version":{"type":"string","description":"Version of the desktop app, if known. If different from the bundled version, the tool reports the mismatch."}
        }, "additionalProperties":false}
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Map {
    version: String,
    entries: Vec<Entry>,
    unresolved_label_sites: usize,
}

#[derive(Deserialize)]
struct Entry {
    path: Vec<String>,
    kind: String,
    platforms: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Deserialize)]
struct Doc {
    page: String,
    markdown: String,
}

const MAP: &str = include_str!(concat!(env!("OUT_DIR"), "/app-map.json"));
const DOCS: &str = include_str!(concat!(env!("OUT_DIR"), "/help-docs.json"));
fn corpus() -> &'static (Map, Vec<Doc>) {
    static CORPUS: OnceLock<(Map, Vec<Doc>)> = OnceLock::new();
    CORPUS.get_or_init(|| {
        (
            serde_json::from_str(MAP).expect("built app map"),
            serde_json::from_str(DOCS).expect("built help docs"),
        )
    })
}

fn words(value: &str) -> BTreeSet<String> {
    value
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let lower = word.to_lowercase();
            match lower.as_str() {
                "computers" | "machine" | "machines" | "computer" => "computer".into(),
                "signed" | "signin" => "sign".into(),
                "accounts" => "account".into(),
                "bots" => "bot".into(),
                "sessions" => "session".into(),
                "settings" => "setting".into(),
                "create" | "creating" | "created" => "new".into(),
                _ => lower.trim_end_matches('s').to_owned(),
            }
        })
        .filter(|word| {
            !word.is_empty()
                && !matches!(
                    word.as_str(),
                    "how"
                        | "do"
                        | "i"
                        | "a"
                        | "an"
                        | "the"
                        | "my"
                        | "me"
                        | "to"
                        | "in"
                        | "on"
                        | "of"
                        | "can"
                        | "where"
                        | "kuvo"
                        | "what"
                        | "is"
                        | "it"
                        | "for"
                        | "with"
                )
        })
        .collect()
}

fn overlap(query: &BTreeSet<String>, candidate: &str) -> usize {
    query.intersection(&words(candidate)).count()
}

fn map_paths(question: &str, platform: Option<&str>) -> Vec<Value> {
    let query = words(question);
    let mut candidates: Vec<_> = corpus()
        .0
        .entries
        .iter()
        .filter(|entry| platform.is_none_or(|p| entry.platforms.iter().any(|v| v == p)))
        .filter_map(|entry| {
            let label = entry.path.last()?;
            let matched = overlap(&query, label);
            let context = overlap(&query, &entry.path.join(" "));
            let synonyms = overlap(&query, &entry.keywords.join(" "));
            let actionable = matches!(
                entry.kind.as_str(),
                "page" | "section" | "tab" | "menu item" | "button" | "control" | "field"
            );
            let score = 4 * matched + 3 * synonyms + 2 * context;
            let score = score + usize::from(score > 0 && actionable);
            (score > 0).then_some((score, entry))
        })
        .collect();
    candidates.sort_by(|(a, ea), (b, eb)| {
        b.cmp(a)
            .then(ea.path.len().cmp(&eb.path.len()))
            .then(ea.path.cmp(&eb.path))
    });
    let mut seen = BTreeSet::new();
    candidates
        .into_iter()
        .filter(|(_, entry)| seen.insert((&entry.path, &entry.platforms)))
        .take(12)
        .map(|(_, entry)| json!({"steps":entry.path,"kind":entry.kind,"platforms":entry.platforms}))
        .collect()
}

fn excerpts(question: &str) -> Vec<Value> {
    let query = words(question);
    let mut sections = Vec::new();
    for doc in &corpus().1 {
        let markdown = doc
            .markdown
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .map_or(doc.markdown.as_str(), |(_, body)| body);
        let mut title = doc.page.as_str();
        let mut body = String::new();
        let mut finish = |title: &str, body: &str| {
            let score =
                4 * overlap(&query, title) + 2 * overlap(&query, &doc.page) + overlap(&query, body);
            if score > 0 && !body.trim().is_empty() {
                sections.push((
                    score,
                    json!({"page":doc.page,"section":title,"markdown":body.trim()}),
                ));
            }
        };
        for line in markdown.lines() {
            if let Some(heading) = line.strip_prefix("## ") {
                finish(title, &body);
                title = heading;
                body.clear();
            } else {
                body.push_str(line);
                body.push('\n');
            }
        }
        finish(title, &body);
    }
    sections.sort_by(|a, b| b.0.cmp(&a.0));
    sections
        .into_iter()
        .take(3)
        .map(|(_, section)| section)
        .collect()
}

// Deliberate allowlists: no account emails, connection strings, tokens, IDs,
// prompts, file paths, raw errors, or arbitrary settings enter the help reply.
fn computers(value: &Value) -> Option<Vec<Value>> {
    let rows = value["computers"].as_array()?;
    Some(rows.iter().filter_map(|row| Some(json!({
        "name": row["name"].as_str()?,
        "platform": row["systemType"],
        "reach": row["reach"],
        "boxVersion": row["kuvo"].as_str(),
        "reportedDesktopVersion": if row["systemType"] == "mac" { row["version"].as_str() } else { None },
        "desktopUpdatePending": row["appCheck"].is_string(),
        "agentComputer": row["here"] == true,
        "mainComputer": value["mainComputer"].as_str().is_some_and(|key| row["key"] == key),
    }))).collect())
}
fn accounts(value: &Value) -> Option<Vec<Value>> {
    let agents = value["agents"].as_array()?;
    let engine = value["engine"].as_array()?;
    Some(
        agents
            .iter()
            .chain(engine)
            .filter_map(|row| {
                Some(json!({"name":row["name"].as_str()?, "state":row["state"].as_str()?}))
            })
            .collect(),
    )
}
fn integrations(value: &Value) -> Option<Vec<Value>> {
    Some(value["integrations"].as_array()?.iter().filter(|item| item["added"] == true || item["siteSignedIn"] == true)
        .filter_map(|item| Some(json!({"name":item["title"].as_str()?, "health":item["health"].as_str(), "siteSignedIn":item["siteSignedIn"].as_bool()}))).collect())
}

async fn read(server: &ToolServer, path: &str, cancel: CancellationToken) -> Value {
    match tokio::time::timeout(
        Duration::from_secs(3),
        server.route(Method::GET, path, None, cancel),
    )
    .await
    {
        Ok(Some((200, value))) => value,
        _ => Value::Null,
    }
}

pub(super) async fn answer(server: &ToolServer, args: &Value, cancel: CancellationToken) -> Value {
    let Some(question) = args["question"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty() && q.len() <= 2000)
    else {
        return super::tools::text(
            "Ask a nonempty Kuvo how-to question (at most 2000 bytes).",
            true,
        );
    };
    let platform = match &args["platform"] {
        Value::Null => None,
        Value::String(p) if matches!(p.as_str(), "mac" | "linux" | "windows") => Some(p.as_str()),
        _ => return super::tools::text("Choose mac, linux or windows for platform.", true),
    };
    if !args["version"].is_null() && !args["version"].is_string() {
        return super::tools::text("Version must be a string.", true);
    }
    let version = &corpus().0.version;
    let paths = map_paths(question, platform);
    let docs = excerpts(question);
    // Only look up live sign-in facts for questions where they could help.
    // Passive account reads never start OpenCode.
    let query = words(question);
    let about_accounts = overlap(
        &query,
        "account sign provider model login Claude Codex ChatGPT OpenCode Cursor Grok Gemini Anthropic OpenAI API key subscription",
    ) > 0;
    let about_apps = overlap(
        &query,
        "app integration marketplace connect disconnect reconnect sign login MCP Slack Notion GitHub Google calendar mail",
    ) > 0;
    let (machines, signed_in, local_integrations) = tokio::join!(
        read(server, "kuvo/computers", cancel.clone()),
        async {
            if about_accounts {
                read(server, "kuvo/accounts/catalog?passive=1", cancel.clone()).await
            } else {
                Value::Null
            }
        },
        async {
            if about_apps {
                read(server, "kuvo/integrations", cancel.clone()).await
            } else {
                Value::Null
            }
        }
    );
    if cancel.is_cancelled() {
        return super::tools::text("The call was stopped.", true);
    }
    let local_desktop = server.help_desktop_version();
    let result = json!({
        "version": version,
        "requestedVersion": args["version"],
        "localDesktopVersion": local_desktop,
        "localDesktopVersionMatches": local_desktop.as_deref().map(|desktop| desktop == version && version != "dev"),
        "unresolvedLabelSites": corpus().0.unresolved_label_sites,
        "versionMatches": args["version"].as_str().map(|wanted| wanted == version && version != "dev"),
        "platform": platform,
        "paths": paths,
        "guide": docs,
        "setup": {
            "computers": computers(&machines),
            "accountsOnAgentComputer": accounts(&signed_in),
            "accountReadIncomplete": signed_in.is_null() || !signed_in["engineDown"].is_null() || !signed_in["agentsDown"].is_null()
                || signed_in["agents"].as_array().is_some_and(|agents| agents.iter().any(|agent| agent["state"] == "unchecked")),
            "addedAppsOnAgentComputer": if about_apps { server.help_apps() } else { None },
            "localIntegrations": integrations(&local_integrations),
            "integrationReadIncomplete": local_integrations.is_null() || local_integrations["engineDown"] == true || !local_integrations["problem"].is_null()
        },
        "docsRevision": include_str!("../../../../help/docs-revision").trim(),
        "note": "Paths are navigation candidates, not actions performed. Their kind distinguishes labels and fields from clickable controls. Choose those relevant to the question and use the guide for details, but never use guide-only labels as navigation steps. Dynamic labels may be missing from the map. Null setup means unknown, not absent. The installed app list is the last setup copy this computer has. If the app version differs or is unknown, do not claim these steps match that exact version. Native agent sign-ins use only current previously observed state; unchecked means unknown. Sign-in facts are local readings, not a fresh check of subscriptions or the separate GitHub for Work Queue sign-in. The agent computer may not be the desktop."
    });
    super::tools::text(result.to_string(), false)
}
