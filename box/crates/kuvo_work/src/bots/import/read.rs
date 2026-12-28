//! Source readers: an allowlist of files, never extraction or execution.
use super::{BotPlan, Content, Plan, State};
use crate::wakes::clock;
use jiff::tz::TimeZone;
use kuvo_services::skills::store::{named_package, pack_file};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const FILE_LIMIT: u64 = 2 * 1024 * 1024;
const TOTAL_LIMIT: u64 = 64 * 1024 * 1024;
pub type ReadResult<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Hermes,
    OpenClaw,
    OpenMausBot,
    OpenBot,
    GrokBot,
}
impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hermes => "Hermes Agent",
            Self::OpenClaw => "OpenClaw",
            Self::OpenMausBot => "OpenMausBot",
            Self::OpenBot => "OpenBot",
            Self::GrokBot => "Grok Bot",
        }
    }
    pub fn known(account: &Path) -> Vec<(Self, PathBuf)> {
        let openbot = if cfg!(target_os = "macos") {
            account.join("Library/Application Support/OpenBot")
        } else if cfg!(windows) {
            account.join("AppData/Roaming/OpenBot")
        } else {
            account.join(".config/OpenBot")
        };
        [
            (Self::Hermes, account.join(".hermes")),
            (Self::OpenClaw, account.join(".openclaw")),
            (Self::OpenMausBot, account.join(".openmausbot")),
            (Self::OpenBot, openbot),
        ]
        .into_iter()
        .filter(|(_, p)| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
        .collect()
    }
}

enum Files {
    Folder(PathBuf, u64, usize),
    Zip(zip::ZipArchive<fs::File>, u64, usize),
}
fn safe(path: &str) -> bool {
    !path.is_empty()
        && path.len() < 1024
        && path.split('/').count() <= 16
        && path.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && !p.contains(['\\', ':', '\0'])
                && !p.ends_with(['.', ' '])
        })
}
impl Files {
    fn open(path: &Path) -> ReadResult<Self> {
        let m = fs::symlink_metadata(path).map_err(|_| "That source is not available.")?;
        if m.is_dir() {
            return Ok(Self::Folder(
                path.canonicalize()
                    .map_err(|_| "That folder cannot be read.")?,
                0,
                0,
            ));
        }
        if !m.is_file() {
            return Err("Choose a regular folder or ZIP file.".into());
        }
        let mut z =
            zip::ZipArchive::new(fs::File::open(path).map_err(|_| "That ZIP cannot be read.")?)
                .map_err(|_| "That is not a readable ZIP.")?;
        if z.len() > 10000 {
            return Err("That ZIP has too many files.".into());
        }
        let mut names = BTreeSet::new();
        let mut total = 0u64;
        for i in 0..z.len() {
            let f = z.by_index(i).map_err(|_| "That ZIP cannot be read.")?;
            let name = f.name().map_err(|_| "That ZIP cannot be read.")?;
            let name = name.trim_end_matches('/');
            if !safe(name) || f.is_symlink() || !names.insert(name.to_ascii_lowercase()) {
                return Err("That ZIP contains an unsafe or repeated path.".into());
            }
            total = total.saturating_add(f.size());
        }
        if total > TOTAL_LIMIT {
            return Err("That ZIP is too large to import.".into());
        }
        Ok(Self::Zip(z, 0, 0))
    }
    fn exhausted(&self) -> bool {
        match self {
            Self::Folder(_, u, n) | Self::Zip(_, u, n) => *u >= TOTAL_LIMIT || *n >= 10000,
        }
    }
    fn charge(&mut self, bytes: usize) -> bool {
        let used = match self {
            Self::Folder(_, u, _) | Self::Zip(_, u, _) => u,
        };
        *used = used.saturating_add(bytes as u64);
        *used <= TOTAL_LIMIT
    }
    fn used(&self) -> u64 {
        match self {
            Self::Folder(_, u, _) | Self::Zip(_, u, _) => *u,
        }
    }
    fn path(&self, rel: &str) -> Option<PathBuf> {
        if !safe(rel) {
            return None;
        }
        let Self::Folder(root, _, _) = self else {
            return None;
        };
        let mut p = root.clone();
        for part in rel.split('/') {
            p.push(part);
            if fs::symlink_metadata(&p).ok()?.file_type().is_symlink() {
                return None;
            }
        }
        Some(p)
    }
    fn bytes(&mut self, rel: &str) -> Option<Vec<u8>> {
        if !safe(rel) {
            return None;
        }
        if self.used() >= TOTAL_LIMIT {
            return None;
        }
        let mut r: Box<dyn Read + '_> = match self {
            Self::Folder(_, _, _) => {
                let p = self.path(rel)?;
                if !fs::symlink_metadata(&p).ok()?.is_file() {
                    return None;
                }
                let mut opts = fs::OpenOptions::new();
                kuvo_os::files::no_follow(opts.read(true));
                Box::new(opts.open(p).ok()?)
            }
            Self::Zip(z, _, _) => {
                let f = z.by_name(rel).ok()?;
                if !f.is_file() {
                    return None;
                }
                Box::new(f)
            }
        };
        let mut b = Vec::new();
        r.by_ref().take(FILE_LIMIT + 1).read_to_end(&mut b).ok()?;
        drop(r);
        let used = match self {
            Self::Folder(_, u, _) | Self::Zip(_, u, _) => u,
        };
        *used = used.saturating_add(b.len() as u64);
        (b.len() as u64 <= FILE_LIMIT && *used <= TOTAL_LIMIT).then_some(b)
    }
    fn text(&mut self, rel: &str) -> Option<String> {
        String::from_utf8(self.bytes(rel)?).ok()
    }
    fn json(&mut self, rel: &str) -> Value {
        self.text(rel)
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    fn children(&mut self, rel: &str) -> Vec<String> {
        let count = match self {
            Self::Folder(_, _, count) | Self::Zip(_, _, count) => count,
        };
        if *count >= 10000 {
            return vec![];
        }
        *count += 1;
        let mut out = BTreeSet::new();
        match self {
            Self::Folder(root, _, _) => {
                let p = if rel.is_empty() {
                    Some(root.clone())
                } else {
                    self.path(rel)
                };
                if let Some(p) = p {
                    if let Ok(entries) = fs::read_dir(p) {
                        for e in entries.take(1000).flatten() {
                            if let Ok(n) = e.file_name().into_string() {
                                if safe(&n)
                                    && !n.starts_with('.')
                                    && e.file_type().is_ok_and(|t| !t.is_symlink())
                                {
                                    out.insert(n);
                                }
                            }
                        }
                    }
                }
            }
            Self::Zip(z, _, _) => {
                let prefix = if rel.is_empty() {
                    String::new()
                } else {
                    format!("{rel}/")
                };
                // Every name was decoded and checked when the ZIP was opened.
                for n in z.file_names().flatten() {
                    if let Some(n) = n.strip_prefix(&prefix).and_then(|n| n.split('/').next()) {
                        if !n.is_empty() && !n.starts_with('.') {
                            out.insert(n.into());
                        }
                    }
                }
            }
        }
        out.into_iter().collect()
    }
    fn skill_files(&mut self, base: &str, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> bool {
        if out.len() >= 128
            || rel.split('/').count() > 10
            || out.iter().map(|(_, b)| b.len()).sum::<usize>() > FILE_LIMIT as usize
        {
            return false;
        }
        let p = join(base, rel);
        if let Some(b) = self.bytes(&p) {
            out.push((rel.to_owned(), b));
            return true;
        }
        let children = self.children(&p);
        !children.is_empty()
            && children
                .into_iter()
                .all(|n| self.skill_files(base, &join(rel, &n), out))
    }
}
fn relative(path: &Path, base: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        let std::path::Component::Normal(n) = c else {
            return None;
        };
        parts.push(n.to_str()?);
    }
    let rel = parts.join("/");
    safe(&rel).then_some(rel)
}
fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.into()
    } else if b.is_empty() {
        a.into()
    } else {
        format!("{a}/{b}")
    }
}
fn str_at<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn string_map(v: &Value) -> impl Iterator<Item = (&String, &Value)> {
    v.as_object().into_iter().flatten()
}
fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "api_key",
        "apikey",
        "authorization",
        "credential",
        "private_key",
        "access_key",
        "accesskey",
    ]
    .iter()
    .any(|s| n.contains(s))
}
fn key_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
/// Whether `prefix` starts a word of `low` and a token follows it: at least 12 more letters,
/// digits, `-` or `_` ("sk-proj-…", "Bearer abc…"), not "task-list" or "Aizawa".
fn token_after(low: &str, prefix: &str) -> bool {
    low.match_indices(prefix).any(|(at, _)| {
        let starts = low[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let rest = low[at + prefix.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').count();
        starts && rest >= 12
    })
}
#[derive(Default)]
pub(super) struct Secrets {
    names: BTreeSet<String>,
    values: BTreeSet<String>,
}
impl Secrets {
    // Keep the values in one filter for the whole source, but only shared names
    // and this agent's own names belong in its Vault reminders.
    fn agent_names(&mut self, agent: &Value, auth: &Value) -> BTreeSet<String> {
        let shared = std::mem::take(&mut self.names);
        self.scan_inner(agent, true);
        // The bot's own key is an ID. A server's key is a credential, even
        // when it belongs to a bot later in the same transfer.
        self.scan(&agent["mcpServers"]);
        self.scan_auth(auth);
        for k in rows(&agent["secretNames"])
            .chain(rows(&agent["preferences"]["apiKeyNames"]))
            .filter_map(Value::as_str)
            .filter(|k| key_name(k))
        {
            self.names.insert(k.into());
        }
        std::mem::replace(&mut self.names, shared)
    }

    fn add(&mut self, k: &str, v: &Value) {
        if key_name(k) {
            self.names.insert(k.into());
        }
        if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
            self.values.insert(s.to_owned());
        }
    }
    fn scan(&mut self, v: &Value) {
        self.scan_inner(v, false)
    }
    fn scan_inner(&mut self, v: &Value, structural: bool) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if matches!(k.as_str(), "env" | "environment" | "headers") {
                        for (k, v) in string_map(v) {
                            self.add(k, v)
                        }
                        for pair in rows(v) {
                            if let Some(key) = pair["key"].as_str() {
                                self.add(key, &pair["value"])
                            }
                        }
                    } else if (secret_name(k) || k == "key" && !structural) && v.is_string() {
                        self.add(k, v)
                    } else if k == "envPassthrough" {
                        for name in rows(v).filter_map(Value::as_str) {
                            self.add(name, &Value::Null)
                        }
                    } else if k == "url" {
                        if let Some(url) = v.as_str().and_then(|u| url::Url::parse(u).ok()) {
                            if !url.username().is_empty() {
                                self.add("URL_USERNAME", &json!(url.username()))
                            }
                            if let Some(password) = url.password() {
                                self.add("URL_PASSWORD", &json!(password))
                            }
                            for (name, value) in url.query_pairs() {
                                self.add(&name, &json!(value))
                            }
                        }
                    } else if k == "args" {
                        let mut next = None;
                        for arg in rows(v).filter_map(Value::as_str) {
                            if let Some(key) = next.take() {
                                self.add(key, &json!(arg));
                                continue;
                            }
                            if let Some((key, value)) = arg.split_once('=').filter(|(k, _)| {
                                secret_name(k) || k.trim_start_matches('-') == "key"
                            }) {
                                self.add(key.trim_start_matches('-'), &json!(value))
                            } else if arg.starts_with('-')
                                && (secret_name(arg) || arg.trim_start_matches('-') == "key")
                            {
                                next = Some(arg.trim_start_matches('-'))
                            }
                        }
                    } else {
                        self.scan_inner(
                            v,
                            structural
                                || matches!(
                                    k.as_str(),
                                    "agents" | "routines" | "channels" | "source" | "preferences"
                                ),
                        )
                    }
                }
            }
            Value::Array(a) => {
                for v in a {
                    self.scan_inner(v, structural)
                }
            }
            _ => {}
        }
    }
    fn scan_auth(&mut self, v: &Value) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if v.is_string() {
                        self.add(k, v)
                    } else {
                        self.scan_auth(v)
                    }
                }
            }
            Value::Array(a) => {
                for v in a {
                    self.scan_auth(v)
                }
            }
            _ => {}
        }
    }
    fn from(files: &mut Files, root: &str, config: &Value) -> Self {
        let mut s = Self::default();
        s.scan(config);
        for n in [".env", "auth.json", "credentials.json"] {
            if let Some(t) = files.text(&join(root, n)) {
                if n == ".env" {
                    for line in t.lines() {
                        if let Some((k, v)) =
                            line.trim().trim_start_matches("export ").split_once('=')
                        {
                            s.add(k.trim(), &json!(v.trim().trim_matches(['\'', '"'])));
                        }
                    }
                } else if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    s.scan_auth(&v);
                }
            }
        }
        for name in files.children(&join(root, "credentials")) {
            if name.ends_with(".json") {
                if let Some(text) = files.text(&join(&join(root, "credentials"), &name)) {
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        s.scan_auth(&v)
                    }
                }
            }
        }
        s
    }
    pub(super) fn clean(&self, t: &str) -> bool {
        !self.values.iter().any(|s| t.contains(s))
            && !t.contains("-----BEGIN ")
            && !t.lines().any(|l| {
                let low = l.to_ascii_lowercase();
                token_after(&low, "bearer ")
                    || token_after(&low, "sk-")
                    || token_after(&low, "ghp_")
                    || token_after(&low, "xoxb-")
                    || token_after(&low, "aiza")
                    || l.split_once(['=', ':'])
                        .is_some_and(|(k, v)| secret_name(k.trim()) && !v.trim().is_empty())
            })
    }
    fn label(&self, t: &str, fallback: &str) -> String {
        if !t.is_empty() && self.clean(t) {
            t.chars().take(160).collect()
        } else {
            fallback.into()
        }
    }
}
fn text_item(
    bot: &mut BotPlan,
    secrets: &Secrets,
    kind: &str,
    name: &str,
    text: String,
    content: impl FnOnce(String) -> Content,
) {
    if text.trim().is_empty() {
        return;
    }
    if !secrets.clean(&text) {
        bot.skip(kind, name, "May contain a secret. Leave it at the source.");
        return;
    }
    bot.add(
        kind,
        name,
        State::Ready,
        "Ready to import.",
        content(text),
    );
}
fn docs(files: &mut Files, root: &str, bot: &mut BotPlan, s: &Secrets) {
    for n in ["SOUL.md", "AGENTS.md", "IDENTITY.md"] {
        if let Some(t) = files.text(&join(root, n)) {
            text_item(bot, s, "persona", n, t, Content::Persona)
        }
    }
    for n in [
        "MEMORY.md",
        "USER.md",
        "memories/MEMORY.md",
        "memories/USER.md",
    ] {
        if let Some(t) = files.text(&join(root, n)) {
            text_item(bot, s, "memory", n, t, Content::Memory)
        }
    }
    for d in ["memory", "memories"] {
        for n in files.children(&join(root, d)) {
            if n.ends_with(".md") && !matches!(n.as_str(), "MEMORY.md" | "USER.md") {
                if let Some(t) = files.text(&join(&join(root, d), &n)) {
                    text_item(bot, s, "memory", &s.label(&n, "Daily memory"), t, Content::Memory)
                }
            }
        }
    }
}
fn skills(files: &mut Files, root: &str, bot: &mut BotPlan, s: &Secrets, depth: usize) {
    if depth > 4 {
        return;
    }
    for n in files.children(root) {
        let p = join(root, &n);
        if files.text(&join(&p, "SKILL.md")).is_none() {
            skills(files, &p, bot, s, depth + 1);
            continue;
        }
        skill(files, &p, &n, bot, s);
    }
}
fn skill(files: &mut Files, p: &str, n: &str, bot: &mut BotPlan, s: &Secrets) {
    let label = s.label(n, "Skill");
    let mut parts = Vec::new();
    if !files.skill_files(p, "", &mut parts)
        || parts.iter().map(|(_, b)| b.len()).sum::<usize>() > 2 * 1024 * 1024
    {
        bot.skip(
            "skill",
            &label,
            "The skill has unreadable or oversized files.",
        );
        return;
    }
    if parts.iter().any(|(p, b)| {
        !s.clean(p) || secret_name(p) || String::from_utf8(b.clone()).map_or(true, |t| !s.clean(&t))
    }) {
        bot.skip(
            "skill",
            &label,
            "The skill has files that may contain secrets or are not plain text.",
        );
        return;
    }
    let approval = parts.iter().any(|(p, _)| p != "SKILL.md");
    match named_package(
        &n,
        parts.into_iter().map(|(p, b)| pack_file(&p, &b)).collect(),
    ) {
        Ok(pkg)
            if s.clean(&pkg.name)
                && !bot
                    .items
                    .iter()
                    .any(|i| matches!(&i.content,Content::Skill(p) if p.name==pkg.name)) =>
        {
            bot.add(
                "skill",
                &label,
                State::Ready,
                if approval {
                    "Comes over with its scripts."
                } else {
                    "Ready to import."
                },
                Content::Skill(pkg),
            )
        }
        _ => bot.skip("skill", &label, "That skill is not a valid skill package."),
    }
}
fn interval(minutes: u64) -> Option<(String, i64)> {
    if minutes < 5 || minutes > 525600 {
        return None;
    }
    let every = if minutes % 1440 == 0 {
        format!("{}d", minutes / 1440)
    } else if minutes % 60 == 0 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    };
    clock::repeats(&every).then_some((every, (minutes * 60) as i64))
}
fn calendar(time: &str, repeat: &str) -> Option<(String, i64)> {
    let time = time.replace(":", "");
    let every = format!("{repeat}@{time}");
    clock::repeats(&every).then_some((every, 0))
}
fn schedule(v: &Value) -> Option<(String, i64)> {
    // Restricted windows and dates cannot be represented by a repeating wake-up.
    if !v["window"].is_null() || !v["endsAt"].is_null() {
        return None;
    }
    let kind = v["kind"]
        .as_str()
        .or(v["type"].as_str())
        .unwrap_or_default();
    if matches!(kind, "daily" | "weekdays" | "weekly") {
        let time = v["time"].as_str()?;
        let repeat = match kind {
            "daily" => {
                let days: BTreeSet<_> = rows(&v["weekdays"]).filter_map(Value::as_u64).collect();
                if days.is_empty() || days == BTreeSet::from([0, 1, 2, 3, 4, 5, 6]) {
                    "1d".into()
                } else if days == BTreeSet::from([1, 2, 3, 4, 5]) {
                    "weekdays".into()
                } else if days.len() == 1 {
                    let d = *days.first()? as usize;
                    let day = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].get(d)?;
                    let every = format!("1w@{day}{}", time.replace(":", ""));
                    return clock::repeats(&every).then_some((every, 0));
                } else {
                    return None;
                }
            }
            "weekdays" => "weekdays".into(),
            "weekly" => format!(
                "1w@{}",
                ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
                    .get(v["weekday"].as_u64()? as usize)?
            ),
            _ => return None,
        };
        return if kind == "weekly" {
            let every = format!("{repeat}{}", time.replace(":", ""));
            clock::repeats(&every).then_some((every, 0))
        } else {
            calendar(time, &repeat)
        };
    }
    if v["weekdays"].as_array().is_some_and(|a| !a.is_empty()) {
        return None;
    }
    if let Some(ms) = v["everyMs"].as_u64() {
        return (ms % 60000 == 0).then(|| interval(ms / 60000)).flatten();
    }
    if let Some(m) = v["minutes"]
        .as_u64()
        .or(v["intervalMinutes"].as_u64().or(v["everyMinutes"].as_u64()))
    {
        return interval(m);
    }
    if let Some(m) = v["amount"].as_u64() {
        return interval(m.checked_mul(match str_at(v, "unit") {
            "minutes" => 1,
            "hours" => 60,
            "days" => 1440,
            _ => return None,
        })?);
    }
    if let Some(e) = v
        .as_str()
        .or(v["expr"].as_str())
        .or(v["expression"].as_str())
        .or(v["cron"].as_str())
    {
        let p: Vec<_> = e.split_whitespace().collect();
        if let [m, "*", "*", "*", "*"] = p.as_slice() {
            let n = m.strip_prefix("*/")?.parse::<u64>().ok()?;
            return (n > 0 && 60 % n == 0)
                .then(|| interval(n))
                .flatten()
                .map(|(e, s)| (e, -s));
        }
        if let ["0", h, "*", "*", "*"] = p.as_slice()
            && let Some(step) = h.strip_prefix("*/")
        {
            let n = step.parse::<u64>().ok()?;
            return (n > 0 && n < 24 && 24 % n == 0)
                .then(|| interval(n * 60))
                .flatten()
                .map(|(e, s)| (e, -s));
        }
        if let [minute, hour, "*", "*", day] = p.as_slice() {
            let m = minute.parse::<u8>().ok()?;
            let h = hour.parse::<u8>().ok()?;
            if m >= 60 || h >= 24 {
                return None;
            }
            let time = format!("{h:02}{m:02}");
            if *day == "*" {
                return calendar(&time, "1d");
            }
            if matches!(*day, "1-5" | "MON-FRI" | "mon-fri") {
                return calendar(&time, "weekdays");
            }
            let d = day.parse::<usize>().ok()?;
            let name = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].get(d)?;
            let every = format!("1w@{name}{time}");
            return clock::repeats(&every).then_some((every, 0));
        }
    }
    None
}
fn routine(bot: &mut BotPlan, s: &Secrets, v: &Value, zone: &TimeZone) {
    let name = s.label(str_at(v, "name"), "Routine");
    let note = v["prompt"]
        .as_str()
        .or(v["instruction"].as_str())
        .or(v["payload"]["message"].as_str())
        .unwrap_or_default();
    if v["enabled"] == false
        || v["active"] == false
        || v["state"] == "paused"
        || v.get("script").is_some_and(|v| !v.is_null() && v != "")
        || v["no_agent"] == true
        || v["payload"]["kind"] == "systemEvent"
        || v["checks"].as_array().is_some_and(|a| !a.is_empty())
    {
        bot.skip(
            "wake",
            &name,
            "Paused or uses a trigger or script Kuvo cannot carry.",
        );
        return;
    }
    if let Some((every, seconds)) =
        schedule(&v["schedule"]).filter(|_| !note.is_empty() && s.clean(note))
    {
        let named = [&v["schedule"], v].into_iter().find_map(|obj| {
            ["timezone", "timeZone", "time_zone", "tz"].into_iter()
                .map(|key| str_at(obj, key).trim()).find(|name| !name.is_empty())
        }).unwrap_or_default();
        let Some(every) = super::schedules::local_time(&every, seconds, named, zone) else {
            bot.skip("wake", &name, "Kuvo can’t keep this schedule exactly in your time zone.");
            return;
        };
        let key = match v["key"].as_str().or(v["id"].as_str()).filter(|k| !k.is_empty()) {
            Some(id) => super::text_digest(id),
            None => super::text_digest(&format!("{name}\0{note}")),
        };
        bot.add(
            "wake",
            &name,
            State::Ready,
            "Repeats on this computer's clock.",
            Content::Wake(super::schedules::Routine {
                key,
                every,
                seconds,
                note: note.into(),
                letters: None,
                converted_for: (!named.is_empty()).then(|| zone.clone()),
            }),
        );
    } else {
        bot.skip(
            "wake",
            &name,
            "This routine has a schedule or instructions Kuvo cannot carry.",
        )
    }
}
fn mcp(bot: &mut BotPlan, s: &mut Secrets, config: &Value) {
    let entries: Vec<(&str, &Value)> = if let Some(a) = config.as_array() {
        a.iter().map(|v| (str_at(v, "name"), v)).collect()
    } else {
        string_map(config).map(|(n, v)| (n.as_str(), v)).collect()
    };
    for (n, v) in entries {
        s.scan(v);
        let name = s.label(n, "MCP server");
        // Never retain environment/header values, URL credentials, paths or query strings.
        // Arguments are free text and may contain keys, so the user supplies them again.
        let value = if let Some(url) = v["url"]
            .as_str()
            .and_then(|u| url::Url::parse(u).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        {
            Some(
                json!({"type":"remote","url":url.origin().ascii_serialization(),"disabled":true,"codemode":false}),
            )
        } else if let Some(c) = v["command"]
            .as_str()
            .filter(|c| !c.is_empty() && s.clean(c) && !c.contains(char::is_whitespace))
        {
            Some(json!({"type":"local","command":[c],"disabled":true,"codemode":false}))
        } else {
            None
        };
        if let Some(value) = value.filter(|v| s.clean(&v.to_string())) {
            bot.add(
                "integration",
                &name,
                State::Ready,
                "Arrives turned off. Add its arguments, address path and keys again.",
                Content::Mcp(value),
            )
        } else {
            bot.skip(
                "integration",
                &name,
                "Enter this server again in Integrations.",
            )
        }
    }
}
fn channels(bot: &mut BotPlan, s: &Secrets, v: &Value) {
    for (k, _) in string_map(v) {
        bot.skip("channel", &s.label(k, "Channel"), "Channels don’t come over yet.")
    }
    for v in rows(v) {
        bot.skip(
            "channel",
            &s.label(str_at(v, "name"), "Channel"),
            "Channels don’t come over yet.",
        )
    }
}
fn finish(bot: &mut BotPlan, s: &Secrets) {
    for k in s.names.iter().filter(|k| !s.values.contains(*k)) {
        bot.skip("secret", k, "Add this key to your vault yourself.")
    }
    // (Chats that come over as conversations are their own items.)
    if !bot.items.iter().any(|i| i.kind == "chat") {
        bot.skip(
            "history",
            "Chat history",
            "Past chats stay behind. Its memories keep what it learned.",
        );
    }
}
/// The most chats, and messages in one, a transfer brings.
const CHATS: usize = 500;
const MESSAGES: usize = 5000;
const MESSAGE_TEXT: usize = 100_000;
/// A message's time, from milliseconds, seconds or an ISO date.
fn moment(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_f64() {
        return Some(if n < 1e11 { (n * 1000.0) as i64 } else { n as i64 });
    }
    let text = v.as_str()?;
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.as_millisecond())
}
/// A message's words: a string, or its text parts.
fn words(v: &Value) -> Option<String> {
    if let Some(t) = v.as_str() {
        return Some(t.to_owned());
    }
    let parts: Vec<&str> = rows(v)
        .filter(|p| p["type"].as_str().is_none_or(|t| t == "text"))
        .filter_map(|p| p["text"].as_str())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}
/// An OpenBot transfer's chats (`agents/<key>/history/…`, its index): each a conversation that
/// comes over, or stays behind where it may hold a secret. Read leniently: `threads` (or
/// `conversations`, or a list), each with its `messages` or a `path` to them in the same folder.
fn chats(files: &mut Files, root: &str, index: &str, bot: &mut BotPlan, s: &Secrets) {
    if !index.starts_with(&format!("{root}/")) || !safe(index) {
        return;
    }
    let said = files.json(index);
    let threads: Vec<Value> = if said.is_array() {
        rows(&said).cloned().collect()
    } else {
        rows(&said["threads"])
            .chain(rows(&said["conversations"]))
            .cloned()
            .collect()
    };
    for t in threads.iter().take(CHATS) {
        let id = t["id"].as_str().or(t["key"].as_str()).unwrap_or_default();
        if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            continue;
        }
        let title = s.label(t["title"].as_str().or(t["name"].as_str()).unwrap_or_default(), "Chat");
        let messages: Value = if t["messages"].is_array() {
            t["messages"].clone()
        } else if let Some(path) = t["path"].as_str().or(t["file"].as_str()) {
            let path = if path.starts_with(&format!("{root}/")) { path.to_owned() } else { join(&parent(index), path) };
            if !path.starts_with(&format!("{root}/")) || !safe(&path) {
                continue;
            }
            let read = files.json(&path);
            if read.is_array() { read } else { read["messages"].clone() }
        } else {
            continue;
        };
        let mut said = Vec::new();
        let mut clean = true;
        for m in rows(&messages).take(MESSAGES) {
            let role = m["role"].as_str().or(m["author"]["role"].as_str()).or(m["author"].as_str()).unwrap_or_default();
            let user = match role {
                "user" | "human" => true,
                "assistant" | "agent" | "ai" | "bot" | "model" => false,
                _ => continue,
            };
            let Some(text) = words(&m["text"]).or_else(|| words(&m["content"])) else { continue };
            if text.trim().is_empty() {
                continue;
            }
            if !s.clean(&text) {
                clean = false;
                break;
            }
            let text: String = text.chars().take(MESSAGE_TEXT).collect();
            let at = moment(&m["createdAt"]).or_else(|| moment(&m["time"])).or_else(|| moment(&m["timestamp"])).unwrap_or(0);
            said.push((user, text, at));
        }
        if !clean {
            bot.skip("chat", &title, "May contain a secret. Leave it at the source.");
        } else if !said.is_empty() {
            bot.add("chat", &title, State::Ready, "Comes over as a conversation.", Content::Chat { id: id.to_owned(), messages: said });
        }
    }
}
fn parent(path: &str) -> String {
    path.rsplit_once('/').map(|(p, _)| p.to_owned()).unwrap_or_default()
}
fn config_yaml(files: &mut Files, root: &str) -> Value {
    files
        .text(&join(root, "config.yaml"))
        .and_then(|s| serde_norway::from_str(&s).ok())
        .unwrap_or_default()
}
fn hermes(files: &mut Files, zone: &TimeZone) -> Vec<BotPlan> {
    let mut profiles = vec![(String::new(), "Hermes Agent".into())];
    profiles.extend(
        files
            .children("profiles")
            .into_iter()
            .map(|n| (join("profiles", &n), n)),
    );
    profiles
        .into_iter()
        .filter_map(|(root, name)| {
            if files.text(&join(&root, "SOUL.md")).is_none()
                && files.text(&join(&root, "config.yaml")).is_none()
            {
                return None;
            }
            let c = config_yaml(files, &root);
            let mut s = Secrets::from(files, &root, &c);
            let separate = files.json(&join(&root, "mcp.json"));
            s.scan(&separate);
            let mut bot = BotPlan::new(&root, &s.label(&name, "Hermes Agent"));
            mcp(&mut bot, &mut s, &c["mcp_servers"]);
            mcp(&mut bot, &mut s, &separate["mcpServers"]);
            docs(files, &root, &mut bot, &s);
            skills(files, &join(&root, "skills"), &mut bot, &s, 0);
            let jobs = files.json(&join(&root, "cron/jobs.json"));
            for j in rows(if jobs.is_array() {
                &jobs
            } else {
                &jobs["jobs"]
            }) {
                routine(&mut bot, &s, j, zone)
            }
            channels(&mut bot, &s, &c["platforms"]);
            channels(&mut bot, &s, &c["gateway"]);
            finish(&mut bot, &s);
            Some(bot)
        })
        .collect()
}
fn claw(files: &mut Files, zone: &TimeZone) -> Vec<BotPlan> {
    let mut c = files.json("openclaw.json");
    if !c.is_object()
        && files.text("workspace/SOUL.md").is_none()
        && files.text("workspace/AGENTS.md").is_none()
    {
        return vec![];
    }
    let list = c.pointer_mut("/agents/list").filter(|v| rows(v).next().is_some())
        .map(Value::take).unwrap_or_else(|| json!([{"id":"main","name":"OpenClaw"}]));
    let mut s = Secrets::from(files, "", &c);
    let jobs = files.json("cron/jobs.json");
    let agents: Vec<_> = rows(&list).filter_map(|a| {
        let id = str_at(a, "id");
        if !safe(id) || id.contains('/') {
            return None;
        }
        let auth = files.json(&format!("agents/{id}/agent/auth-profiles.json"));
        Some((a, id, s.agent_names(a, &auth)))
    }).collect();
    let shared = std::mem::take(&mut s.names);
    agents.into_iter().map(|(a, id, names)| {
        s.names = names;
        s.names.extend(shared.iter().cloned());
        let mut bot = BotPlan::new(id, &s.label(a["name"].as_str().unwrap_or(id), "OpenClaw"));
        let default = if id == "main" || a["default"] == true {
            "workspace".into()
        } else {
            format!("workspace-{id}")
        };
        let stated = a["workspace"]
            .as_str()
            .or(c["agents"]["defaults"]["workspace"].as_str())
            .unwrap_or(&default);
        let root = if let Some(rel) = stated.strip_prefix("~/.openclaw/").filter(|r| safe(r)) {
            rel.to_owned()
        } else if safe(stated) && !stated.starts_with('~') {
            stated.to_owned()
        } else if let Files::Folder(base, _, _) = files {
            relative(Path::new(stated), base).unwrap_or(default)
        } else {
            default
        };
        mcp(&mut bot, &mut s, &c["mcpServers"]);
        mcp(&mut bot, &mut s, &c["mcp"]["servers"]);
        docs(files, &root, &mut bot, &s);
        skills(files, &join(&root, "skills"), &mut bot, &s, 0);
        skills(files, "skills", &mut bot, &s, 0);
        for j in rows(&jobs["jobs"]).filter(|j| j["agentId"].as_str().unwrap_or("main") == id) {
            routine(&mut bot, &s, j, zone)
        }
        channels(&mut bot, &s, &c["channels"]);
        finish(&mut bot, &s);
        bot
    })
    .collect()
}
fn maus(files: &mut Files, zone: &TimeZone) -> Vec<BotPlan> {
    let c = files.json("config.json");
    let mut s = Secrets::from(files, "", &c);
    let list = files.json("bots.json");
    let jobs = files.json("routines.json");
    rows(&list)
        .filter_map(|a| {
            let id = str_at(a, "id");
            if !safe(id) || id.contains('/') {
                return None;
            }
            let mut bot = BotPlan::new(id, &s.label(str_at(a, "name"), "OpenMausBot"));
            let root = join("workspaces", id);
            mcp(&mut bot, &mut s, &c["mcpServers"]);
            for k in [
                "title",
                "soul",
                "instructions",
                "systemPrompt",
                "prompt",
                "description",
                "role",
            ] {
                if let Some(t) = a[k].as_str() {
                    text_item(&mut bot, &s, "persona", k, t.into(), Content::Persona)
                }
            }
            docs(files, &root, &mut bot, &s);
            let skillroot = join(&root, "skills");
            let manifest = files.json(&format!("skill-state/{id}/skills.json"));
            if manifest.is_object() {
                for (name, entry) in string_map(&manifest) {
                    if !safe(name) || name.contains('/') {
                        continue;
                    }
                    if entry["enabled"] == false {
                        bot.skip(
                            "skill",
                            &s.label(name, "Skill"),
                            "This skill is off at the source.",
                        );
                        continue;
                    }
                    let path = if let Some(rev) = entry["storageRevision"]
                        .as_str()
                        .filter(|r| r.len() == 64 && r.bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        join(&join(&skillroot, ".revisions"), rev)
                    } else {
                        join(&skillroot, name)
                    };
                    skill(files, &path, name, &mut bot, &s);
                }
            } else {
                skills(files, &skillroot, &mut bot, &s, 0);
            }
            skills(files, &join(&root, ".agents/skills"), &mut bot, &s, 0);
            for j in rows(&jobs["routines"]).filter(|j| j["botId"] == id) {
                routine(&mut bot, &s, j, zone)
            }
            channels(&mut bot, &s, &c["channels"]);
            finish(&mut bot, &s);
            Some(bot)
        })
        .collect()
}
fn manifest(files: &mut Files, source: Source, zone: &TimeZone) -> ReadResult<Vec<BotPlan>> {
    let (file, format) = if source == Source::OpenBot {
        ("openbot-transfer.json", "openbot-instance-transfer")
    } else {
        ("kuvo-import.json", "kuvo-bot-import")
    };
    let mut c = files.json(file);
    if c["format"] != format || c["version"] != 1 {
        return Err("That import format or version is not supported.".into());
    }
    let agents = c["agents"].take();
    let mut s = Secrets::from(files, "", &c);
    let names: Vec<_> = rows(&agents).map(|a| s.agent_names(a, &Value::Null)).collect();
    let shared = std::mem::take(&mut s.names);
    let mut bots = Vec::new();
    for (a, names) in rows(&agents).zip(names) {
        s.names = names;
        s.names.extend(shared.iter().cloned());
        let id = str_at(a, "key");
        if !safe(id) || id.contains('/') {
            continue;
        }
        let root = join("agents", id);
        let mut bot = BotPlan::new(id, &s.label(str_at(a, "name"), "Imported bot"));
        mcp(&mut bot, &mut s, &c["settings"]["mcpServers"]);
        mcp(&mut bot, &mut s, &a["mcpServers"]);
        for k in ["title", "description", "instructions"] {
            if let Some(t) = a[k].as_str() {
                text_item(&mut bot, &s, "persona", k, t.into(), Content::Persona)
            }
        }
        for m in rows(&a["memories"]) {
            if let Some(t) = m.as_str().or(m["text"].as_str()) {
                text_item(&mut bot, &s, "memory", "Memory", t.into(), |text| Content::Note(source, text))
            }
        }
        docs(files, &root, &mut bot, &s);
        skills(files, &join(&root, "skills"), &mut bot, &s, 0);
        for j in rows(&a["routines"]) {
            routine(&mut bot, &s, j, zone)
        }
        channels(&mut bot, &s, &c["channels"]);
        channels(&mut bot, &s, &a["channels"]);
        if source == Source::OpenBot
            && let Some(index) = a["history"].as_str()
        {
            chats(files, &root, index, &mut bot, &s);
        }
        finish(&mut bot, &s);
        bots.push(bot);
    }
    Ok(bots)
}
fn openbot_folder(files: &mut Files, account: &Path, zone: &TimeZone) -> ReadResult<Vec<BotPlan>> {
    let p = files
        .path("openbot.db")
        .ok_or("Choose the folder containing openbot.db, or a Transfer ZIP.")?;
    // SQLite immutable mode reads without creating journal or shared-memory files. A running
    // database with unapplied WAL data must be exported instead of read as a stale snapshot.
    if fs::metadata(p.with_file_name("openbot.db-wal")).is_ok_and(|m| m.len() > 0) {
        return Err("OpenBot has unsaved database changes. Close it or use Transfer first.".into());
    }
    let mut uri = url::Url::from_file_path(&p).map_err(|_| "That database path cannot be read.")?;
    uri.set_query(Some("immutable=1"));
    let db = rusqlite::Connection::open_with_flags(
        uri.as_str(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|_| "OpenBot's database could not be read.")?;
    let mut stmt = db
        .prepare("SELECT agent_id, agent_json FROM projection_agents WHERE length(agent_json)<=2097152 ORDER BY sort_order LIMIT 101")
        .map_err(|_| "OpenBot's database format is not supported.")?;
    let agents = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|_| "OpenBot's agents could not be read.")?;
    let mut servers = vec![];
    if let Ok(mut q) = db.prepare(
        "SELECT name,command,url,env_json,headers_json,args_json,env_passthrough_json FROM projection_mcp_servers WHERE length(env_json)+length(headers_json)+length(command)+length(url)+length(args_json)+length(env_passthrough_json)<=2097152 LIMIT 100",
    ) {
        if let Ok(rr)=q.query_map([],|r|Ok(json!({"name":r.get::<_,String>(0)?,"command":r.get::<_,String>(1)?,"url":r.get::<_,String>(2)?,"env":serde_json::from_str::<Value>(&r.get::<_,String>(3)?).unwrap_or_default(),"headers":serde_json::from_str::<Value>(&r.get::<_,String>(4)?).unwrap_or_default(),"args":serde_json::from_str::<Value>(&r.get::<_,String>(5)?).unwrap_or_default(),"envPassthrough":serde_json::from_str::<Value>(&r.get::<_,String>(6)?).unwrap_or_default()}))){servers.extend(rr.flatten());}
    }
    let servers = json!(servers);
    let mut channel_rows = vec![];
    if let Ok(mut q) = db.prepare("SELECT channel_json FROM projection_channels WHERE length(channel_json)<=2097152 LIMIT 100") {
        if let Ok(rr) = q.query_map([], |r| r.get::<_, String>(0)) {
            for t in rr.flatten() {
                if let Ok(c) = serde_json::from_str::<Value>(&t) {
                    channel_rows.push(json!({"name":c["name"]}));
                }
            }
        }
    }
    if let Ok(mut q) = db.prepare("SELECT platform FROM projection_messaging_connections LIMIT 100")
    {
        if let Ok(rr) = q.query_map([], |r| r.get::<_, String>(0)) {
            for name in rr.flatten() {
                channel_rows.push(json!({"name":name}));
            }
        }
    }
    // Some projections keep the zone beside the schedule, others inside schedule_json.
    // Only use known column names. Older projections need neither column.
    let zone_column = |table: &str, alias: &str| {
        let Ok(q) = db.prepare(&format!("SELECT * FROM {table} LIMIT 0")) else {
            return "NULL".to_string();
        };
        ["timezone", "time_zone", "tz"].into_iter()
            .find(|name| q.column_names().any(|col| col.eq_ignore_ascii_case(name)))
            .map(|name| format!("NULLIF({alias}.{name}, '')"))
            .unwrap_or_else(|| "NULL".into())
    };
    let routines_sql = format!(
        "SELECT CAST(r.routine_id AS TEXT),r.name,r.instruction,r.active,t.schedule_json,COALESCE({},{})
         FROM projection_agent_routines r JOIN projection_routine_triggers t ON r.routine_id=t.routine_id
         WHERE r.agent_id=?1 AND length(r.instruction)+length(t.schedule_json)<=2097152 LIMIT 50",
        zone_column("projection_routine_triggers", "t"),
        zone_column("projection_agent_routines", "r"),
    );
    let channel_rows = json!(channel_rows);
    let mut s = Secrets::from(files, "", &servers);
    let mut records = Vec::new();
    for row in agents {
        let (id, t) = row.map_err(|_| "OpenBot's agents could not be read.")?;
        if !files.charge(t.len()) {
            return Err("The source is too large.".into());
        }
        let a: Value =
            serde_json::from_str(&t).map_err(|_| "OpenBot's agent could not be read.")?;
        let names = s.agent_names(&a, &Value::Null);
        records.push((id, a, names));
    }
    let mut bots = Vec::new();
    let shared = std::mem::take(&mut s.names);
    for (id, a, names) in records {
        s.names = names;
        s.names.extend(shared.iter().cloned());
        let mut bot = BotPlan::new(&id, &s.label(str_at(&a, "name"), "OpenBot"));
        mcp(&mut bot, &mut s, &servers);
        channels(&mut bot, &s, &channel_rows);
        for k in ["title", "description", "instructions"] {
            if let Some(t) = a[k].as_str() {
                text_item(&mut bot, &s, "persona", k, t.into(), Content::Persona)
            }
        }
        if let Ok(mut q) =
            db.prepare("SELECT text FROM projection_agent_memories WHERE agent_id=?1 AND length(text)<=2097152 LIMIT 512")
        {
            if let Ok(rr) = q.query_map([&id], |r| r.get::<_, String>(0)) {
                for t in rr.flatten() {
                    if !files.charge(t.len()){return Err("The source is too large.".into())}
                    text_item(&mut bot, &s, "memory", "Memory", t, |text| Content::Note(Source::OpenBot, text))
                }
            }
        }
        if let Ok(mut q) = db.prepare(&routines_sql)
            && let Ok(entries) = q.query_map([&id], |row| {
                let schedule: Value = serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default();
                Ok(json!({
                    "key": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "instruction": row.get::<_, String>(2)?,
                    "active": row.get::<_, bool>(3)?,
                    "schedule": schedule,
                    "timezone": row.get::<_, Option<String>>(5)?,
                }))
            })
        {
            for entry in entries.flatten() {
                routine(&mut bot, &s, &entry, zone);
            }
        }
        // Read only the chosen folder, or the normal OpenBot workspace root on this computer.
        let requested = Path::new(str_at(&a, "workspacePath"));
        let contained = if let Files::Folder(base, _, _) = files {
            relative(requested, base)
        } else {
            None
        };
        let mut read_workspace = false;
        if let Some(root) = contained {
            docs(files, &root, &mut bot, &s);
            skills(files, &join(&root, ".agents/skills"), &mut bot, &s, 0);
            skills(files, &join(&root, ".claude/skills"), &mut bot, &s, 0);
            read_workspace = true;
        } else if let Files::Folder(base, _, _) = files {
            let expected = if cfg!(target_os = "macos") {
                account.join("Library/Application Support/OpenBot")
            } else if cfg!(windows) {
                account.join("AppData/Roaming/OpenBot")
            } else {
                account.join(".config/OpenBot")
            };
            if expected.canonicalize().ok().as_ref() == Some(base) {
                let mut workspace_root = account.to_path_buf();
                workspace_root.push("OpenBot");
                workspace_root.push("Bots");
                if account
                    .join("OpenBot")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                {
                    if let Some(rel) = relative(requested, &workspace_root) {
                        // The root and every component of the recorded relative path must be real.
                        if let Ok(mut ws) = Files::open(&workspace_root) {
                            docs(&mut ws, &rel, &mut bot, &s);
                            skills(&mut ws, &join(&rel, ".agents/skills"), &mut bot, &s, 0);
                            skills(&mut ws, &join(&rel, ".claude/skills"), &mut bot, &s, 0);
                            match files {
                                Files::Folder(_, used, _) | Files::Zip(_, used, _) => {
                                    *used = used.saturating_add(ws.used())
                                }
                            }
                            read_workspace = true;
                        }
                    }
                }
            }
        }
        if !read_workspace {
            bot.skip(
                "skill",
                "Other workspace skills",
                "Use Transfer for skills outside the picked folder.",
            );
        }
        finish(&mut bot, &s);
        bots.push(bot);
    }
    Ok(bots)
}
/// The source of a ZIP the person picked: a Grok Bot export or an OpenBot transfer.
pub fn sniff(path: &Path) -> ReadResult<Source> {
    if !path.is_absolute() {
        return Err("Choose a full path on this computer.".into());
    }
    let mut files = Files::open(path)?;
    if files.text("kuvo-import.json").is_some() {
        return Ok(Source::GrokBot);
    }
    if files.text("openbot-transfer.json").is_some() {
        return Ok(Source::OpenBot);
    }
    Err("Kuvo can’t read that file. Choose a Grok Bot export or an OpenBot transfer file.".into())
}
pub fn read(source: Source, path: &Path, account: &Path, zone: &TimeZone) -> ReadResult<Plan> {
    if !path.is_absolute() {
        return Err("Choose a full path on this computer.".into());
    }
    let mut files = Files::open(path)?;
    let manifest_identity = match source {
        Source::OpenBot => Some("openbot".to_owned()),
        Source::GrokBot => {
            let m = files.json("kuvo-import.json");
            let id = m["sourceId"]
                .as_str()
                .filter(|id| key_name(id))
                .ok_or("The export needs a stable sourceId.")?;
            Some(id.to_owned())
        }
        _ => None,
    };
    let mut bots = match source {
        Source::Hermes => hermes(&mut files, zone),
        Source::OpenClaw => claw(&mut files, zone),
        Source::OpenMausBot => maus(&mut files, zone),
        Source::OpenBot => {
            if files.text("openbot-transfer.json").is_some() {
                manifest(&mut files, source, zone)?
            } else {
                openbot_folder(&mut files, account, zone)?
            }
        }
        Source::GrokBot => manifest(&mut files, source, zone)?,
    };
    if files.exhausted() {
        return Err("The selected source is too large to import at once.".into());
    }
    if bots.is_empty() {
        return Err("No bots were found in that source.".into());
    }
    if bots.len() > 100 {
        return Err("Choose a source with at most 100 bots.".into());
    }
    use sha2::{Digest, Sha256};
    for b in &mut bots {
        b.key = format!("{:x}", Sha256::digest(b.key.as_bytes()));
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "That source cannot be read.")?;
    Ok(Plan {
        source,
        identity: manifest_identity.unwrap_or_else(|| canonical.to_string_lossy().into_owned()),
        source_path: canonical,
        bots,
    })
}
