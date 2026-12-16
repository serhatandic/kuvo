//! A saved coding-agent conversation as clients read it: its header with the
//! computer's "Summarize long conversations at" setting where its agent takes
//! it (PROTOCOL.md, "Session context").

use crate::accounts::{AgentKind, Provider};
use kuvo_store::files;
use serde_json::{Map, Value, json};
use std::path::Path;

/// COMPAT(2027-03-11): Saved token count, or the legacy setting that disabled summaries on large models.
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compaction {
    At(u32),
    Never,
}

pub const BOTS_FILE: &str = "box/conversation-compaction-bots.json";
pub const SESSIONS_FILE: &str = "box/conversation-compaction-sessions.json";
pub const OVERRIDE: &str = "summarizeLimit";

pub fn global_file(bot: bool) -> &'static str {
    if bot { BOTS_FILE } else { SESSIONS_FILE }
}
const DEFAULT: Compaction = Compaction::At(400_000);

fn thousands(n: u64) -> String {
    let text = format!("{}.{:03}", n / 1000, n % 1000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Compaction {
    pub fn id(self) -> String {
        match self {
            Self::At(tokens) => tokens.to_string(),
            Self::Never => "never".into(),
        }
    }

    /// The field is in thousands; retain fractional thousands without rounding.
    pub fn field(self) -> String {
        match self {
            Self::At(n) => {
                let mut text = thousands(u64::from(n));
                if n >= 50_000_000 && !text.contains('.') {
                    text.push_str(".0");
                }
                text
            }
            Self::Never => String::new(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let text = text.trim();
        let (number, thousands) = match text.strip_suffix(['k', 'K']) {
            Some(n) => (n.trim(), true),
            None => (
                text,
                text.contains('.') || text.parse::<u32>().is_ok_and(|n| n < 50_000),
            ),
        };
        let invalid = "Enter a whole number of tokens from 50,000 up to 4,294,967,295.";
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        if whole.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
            || fraction.len() > 3
        {
            return Err("Enter a number of tokens, such as 250k.");
        }
        let whole: u64 = whole.parse().map_err(|_| invalid)?;
        let tokens = if thousands {
            let frac: u64 = fraction.parse().unwrap_or(0);
            whole
                .checked_mul(1000)
                .and_then(|n| n.checked_add(frac * 10u64.pow(3 - fraction.len() as u32)))
                .ok_or(invalid)?
        } else {
            whole
        };
        if tokens < 50_000 {
            return Err("Enter 50k or more.");
        }
        if tokens > u32::MAX as u64 {
            return Err(invalid);
        }
        Ok(Self::At(tokens as u32))
    }

    fn saved(value: &str) -> Option<Self> {
        if value == "never" {
            Some(Self::Never)
        } else {
            value
                .parse::<u32>()
                .ok()
                .filter(|n| *n >= 50_000)
                .map(Self::At)
        }
    }

    fn read_file(home: &Path, file: &str) -> Option<Self> {
        files::read(&home.join(file))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<String>(&bytes).ok())
            .and_then(|saved| Self::saved(&saved))
    }

    /// COMPAT(2027-03-11): Legacy value continues to supply both rows until independently edited.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn read(home: &Path) -> Self {
        Self::read_file(home, "box/conversation-compaction.json").unwrap_or(DEFAULT)
    }

    pub fn global(home: &Path, bot: bool) -> Self {
        Self::read_file(home, global_file(bot)).unwrap_or_else(|| Self::read(home))
    }

    pub fn write_global(self, home: &Path, bot: bool) -> std::io::Result<()> {
        files::write_secret(
            &home.join(global_file(bot)),
            &serde_json::to_vec(&self.id())?,
        )
    }

    pub fn overridden(header: &Map<String, Value>) -> Option<Self> {
        header
            .get(OVERRIDE)
            .and_then(Value::as_str)
            .and_then(Self::saved)
            .filter(|choice| matches!(choice, Self::At(_)))
    }

    pub fn for_header(home: &Path, header: &Map<String, Value>, bot: bool) -> Self {
        Self::overridden(header).unwrap_or_else(|| Self::global(home, bot))
    }

    pub fn for_session(home: &Path, session: &str, bot: bool) -> Self {
        crate::session_store::saved_header(home, session)
            .as_ref()
            .map(|header| Self::for_header(home, header, bot))
            .unwrap_or_else(|| Self::global(home, bot))
    }
}

/// The agents that summarize at this computer's choice, where their runtime can summarize.
pub fn chooses(kind: AgentKind, summarizes: bool) -> bool {
    summarizes
        && matches!(
            kind,
            AgentKind::Claude | AgentKind::Codex | AgentKind::Grok | AgentKind::Antigravity
        )
}

/// The agents that take no such choice of their own: Kuvo asks them to summarize once a turn
/// ends past it.
pub fn asked_at_limit(kind: AgentKind) -> bool {
    kind == AgentKind::Antigravity
}

fn setting(
    home: &Path,
    header: &Map<String, Value>,
    bot: bool,
    kind: AgentKind,
    window: Option<u64>,
    summarizes: bool,
) -> Value {
    let own = Compaction::overridden(header);
    let global = Compaction::global(home, bot);
    let choice = own.unwrap_or(global);
    let row = if bot {
        "Bots' conversations"
    } else {
        "Sessions and chats"
    };
    let placeholder = match global {
        Compaction::At(_) => format!("{}k", global.field()),
        Compaction::Never => String::new(),
    };
    let effective = summarize_at(kind, window, choice, summarizes);
    let line = match (effective, choice) {
        (Some(at), _) => format!("Summarizes at {}k", thousands(at)),
        (None, Compaction::At(at)) if window.is_some_and(|w| w > 0 && u64::from(at) > w) => {
            format!("{}k exceeds model limit", choice.field())
        }
        (None, Compaction::At(_)) => format!("Summarizes at {}k or sooner", choice.field()),
        (None, Compaction::Never)
            if kind == AgentKind::Claude && window.is_some_and(|w| w >= 900_000) =>
        {
            "Automatic summaries off".into()
        }
        (None, Compaction::Never) => "Agent decides when to summarize".into(),
    };
    json!({
        "kind": "text", "value": own.map_or_else(String::new, Compaction::field),
        "label": "Summarize at", "suffix": "k", "placeholder": placeholder,
        "line": line, "source": if own.is_some() {"This conversation"} else {row},
        "can": true, "canFollow": own.is_some(), "followTitle": "Follow Settings",
        "effective": effective,
        "maxTokens": window.map(|w| summary_ceiling(kind,w)),
    })
}

fn summary_ceiling(kind: AgentKind, window: u64) -> u64 {
    match kind {
        AgentKind::Claude => window.saturating_sub(33_000),
        AgentKind::Codex => (window as u128 * 90 / 100) as u64,
        _ => (window as u128 * 85 / 100) as u64,
    }
}

/// Where a conversation on a model holding `window` tokens is summarized by
/// itself, or `None` where its agent decides instead.
pub fn summarize_at(
    kind: AgentKind,
    window: Option<u64>,
    choice: Compaction,
    summarizes: bool,
) -> Option<u64> {
    if !chooses(kind, summarizes) {
        return None;
    }
    let at = match choice {
        Compaction::At(tokens) => u64::from(tokens),
        Compaction::Never if kind == AgentKind::Claude && window.is_none_or(|w| w < 900_000) => {
            400_000
        }
        Compaction::Never => return None,
    };
    // Show the agent's actual threshold only when the model's window is known and
    // the chosen limit takes effect before its own.
    let Some(window) = window.filter(|w| *w > 0) else {
        return (kind == AgentKind::Antigravity).then_some(at);
    };
    if at > summary_ceiling(kind, window) {
        return None;
    }
    Some(if kind == AgentKind::Grok {
        ((grok_percent(at, window) as u128 * window as u128) / 100) as u64
    } else { at })
}

/// Grok's nearest whole percent, capped at its native margin.
pub fn grok_percent(tokens: u64, window: u64) -> u64 {
    (((tokens as u128 * 100 + window as u128 / 2) / window as u128).clamp(1, 85)) as u64
}

/// The header with what a client shows for it.
pub fn for_clients(
    mut header: Map<String, Value>,
    home: &Path,
    summarizes: impl Fn(AgentKind) -> bool,
) -> Map<String, Value> {
    let kind = header
        .get("contextModel")
        .or_else(|| header.get("model"))
        .and_then(|model| model["providerID"].as_str())
        .and_then(Provider::of_model)
        .map(|provider| provider.kind);
    if let Some(time) = header.get_mut("time").and_then(Value::as_object_mut)
        && !time.contains_key("activity")
        && let Some(at) = time.get("idle").or_else(|| time.get("created")).cloned()
    {
        time.insert("activity".into(), at);
    }
    let Some(kind) = kind.filter(|kind| chooses(*kind, summarizes(*kind))) else {
        return header;
    };
    let bot = header
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| crate::bot_memory::bot_folder(home, id, &header).is_some());
    let window = header
        .get("context")
        .and_then(|c| c["window"].as_u64())
        .or_else(|| header.get("contextWindow").and_then(Value::as_u64));
    let control = setting(home, &header, bot, kind, window, summarizes(kind));
    if let Some(context) = header.get_mut("context").and_then(Value::as_object_mut) {
        context.remove("summarizeAt");
        if let Some(at) = control["effective"].as_u64() {
            context.insert("summarizeAt".into(), at.into());
        }
    }
    header.insert("summarize".into(), control);
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizing_follows_each_agents_margin() {
        let at = Compaction::At(400_000);
        assert_eq!(
            summarize_at(AgentKind::Codex, Some(1_000_000), at, true),
            Some(400_000)
        );
        assert_eq!(summarize_at(AgentKind::Codex, Some(400_000), at, true), None);
        assert_eq!(summarize_at(AgentKind::Cursor, None, at, true), None);
        assert_eq!(summarize_at(AgentKind::Antigravity, Some(1_000_000), at, false), None);
        let never = Compaction::Never;
        assert_eq!(summarize_at(AgentKind::Claude, Some(200_000), never, true), None);
        assert_eq!(
            summarize_at(AgentKind::Claude, Some(500_000), never, true),
            Some(400_000)
        );
        assert_eq!(
            summarize_at(AgentKind::Claude, Some(1_000_000), never, true),
            None
        );
        assert_eq!(summarize_at(AgentKind::Grok, None, never, true), None);
    }

    #[test]
    fn a_runtime_that_cannot_summarize_is_not_offered_it() {
        let home = tempfile::tempdir().unwrap();
        let header = json!({
            "id": "ses_antigravity",
            "model": {"providerID": "antigravity", "id": "gemini-4-neon"},
            "context": {"used": 450_000, "window": 1_048_576}
        });
        let read = |summarizes: bool| {
            for_clients(
                header.as_object().unwrap().clone(),
                home.path(),
                move |_| summarizes,
            )
        };
        let without = read(false);
        assert!(without.get("summarize").is_none());
        assert!(without["context"].get("summarizeAt").is_none());
        let with = read(true);
        assert_eq!(with["summarize"]["label"], "Summarize at");
        assert_eq!(with["context"]["summarizeAt"], 400_000);
    }

    #[test]
    fn context_says_only_what_is_known_about_the_summary_point() {
        let home = tempfile::tempdir().unwrap();
        let mut header = json!({"id":"ses_chat","model":{"providerID":"codex-cli","id":"gpt"},
            "context":{"used":196000,"window":258400,"summarizeAt":245000}});
        let read = |header: &Value| for_clients(header.as_object().unwrap().clone(), home.path(), |_| true);
        let view = read(&header);
        assert_eq!(view["summarize"]["line"], "400k exceeds model limit");
        assert_eq!(view["summarize"]["placeholder"], "400k");
        assert!(view["summarize"]["effective"].is_null());
        assert!(view["context"].get("summarizeAt").is_none());
        header[OVERRIDE] = json!("240000");
        assert_eq!(
            read(&header)["summarize"]["line"],
            "Summarizes at 240k or sooner"
        );
        header["context"]["window"] = Value::Null;
        assert_eq!(
            read(&header)["summarize"]["line"],
            "Summarizes at 240k or sooner"
        );
        header[OVERRIDE] = Value::Null;
        Compaction::Never.write_global(home.path(), false).unwrap();
        let view = read(&header);
        assert_eq!(view["summarize"]["line"], "Agent decides when to summarize");
        assert_eq!(view["summarize"]["placeholder"], "");
        header["model"]["providerID"] = json!("claude-code");
        header["context"]["window"] = json!(1000000);
        assert_eq!(
            read(&header)["summarize"]["line"],
            "Automatic summaries off"
        );
    }

    #[tokio::test]
    async fn separate_rows_and_the_conversations_choice_survive_reopening() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        files::write_secret(
            &home.join("box/conversation-compaction.json"),
            b"\"600000\"",
        )
        .unwrap();
        let id = "ses_bot";
        let root = home.join("agents/sessions");
        let store = crate::session_store::SessionStore::new(root.clone());
        let header = json!({"id": id, "model": {"providerID": "claude-code", "id":"opus"}, "context": {"used": 100000, "window":1000000}, "metadata":{"kuvo":{"bot":"bot_mira"}}});
        store
            .create(header.as_object().unwrap().clone())
            .await
            .unwrap();
        files::write_secret(&home.join("bots/bot_mira/session"), id.as_bytes()).unwrap();
        assert_eq!(Compaction::global(home, true), Compaction::At(600000));
        assert_eq!(Compaction::global(home, false), Compaction::At(600000));
        Compaction::parse("200")
            .unwrap()
            .write_global(home, true)
            .unwrap();
        assert_eq!(
            Compaction::for_session(home, id, true),
            Compaction::At(200000)
        );
        assert_eq!(
            Compaction::for_session(home, "ses_other", false),
            Compaction::At(600000)
        );
        store
            .set_summary_limit(id, Some(Compaction::parse("250.125k").unwrap()))
            .await
            .unwrap();
        Compaction::parse("350000")
            .unwrap()
            .write_global(home, true)
            .unwrap();
        let reopened = crate::session_store::SessionStore::new(root);
        assert_eq!(
            Compaction::for_session(home, id, true),
            Compaction::At(250125)
        );
        let fields = reopened.read(id).await.unwrap().unwrap().into_fields();
        assert_eq!(fields[OVERRIDE], "250125");
        let view = for_clients(fields.clone(), home, |_| true);
        assert_eq!(view["summarize"]["source"], "This conversation");
        assert_eq!(view["summarize"]["value"], "250.125");
        assert_eq!(view["summarize"]["placeholder"], "350k");
        assert_eq!(view["summarize"]["line"], "Summarizes at 250.125k");
        assert_eq!(view["context"]["summarizeAt"], 250125);
        let mut smaller = fields;
        smaller.get_mut("context").unwrap()["window"] = json!(200000);
        let view = for_clients(smaller, home, |_| true);
        assert_eq!(view["summarize"]["effective"], Value::Null);
        assert!(view["context"].get("summarizeAt").is_none());
        assert_eq!(view["summarize"]["line"], "250.125k exceeds model limit");
        reopened.set_summary_limit(id, None).await.unwrap();
        assert_eq!(
            Compaction::for_session(home, id, true),
            Compaction::At(350000)
        );
        assert_eq!(Compaction::global(home, false), Compaction::At(600000));
    }

    #[test]
    fn typed_limits_are_exact_and_invalid_text_is_refused() {
        for value in ["250", "250k", "250000"] {
            assert_eq!(Compaction::parse(value), Ok(Compaction::At(250000)));
        }
        for value in ["0", "49", "49k", "never", "NaN", "1e9", "250.0001", ""] {
            assert!(Compaction::parse(value).is_err(), "{value}");
        }
        for tokens in [50000, 250001, 50000000, u32::MAX] {
            assert_eq!(
                Compaction::parse(&Compaction::At(tokens).field()),
                Ok(Compaction::At(tokens))
            );
        }
        assert_eq!(grok_percent(250000, 400000), 63);
    }

    #[test]
    fn an_unknown_saved_choice_reads_as_the_default() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(Compaction::read(home.path()), DEFAULT);
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let file = home.path().join("box/conversation-compaction.json");
        std::fs::write(&file, "\"600000\"").unwrap();
        assert_eq!(Compaction::read(home.path()), Compaction::At(600_000));
        std::fs::write(&file, "\"never\"").unwrap();
        assert_eq!(Compaction::global(home.path(), true), Compaction::Never);
        assert_eq!(Compaction::global(home.path(), false), Compaction::Never);
        std::fs::write(&file, "600000").unwrap();
        assert_eq!(Compaction::read(home.path()), DEFAULT);
    }
}
