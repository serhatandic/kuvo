//! Read GitHub using the configured GitHub CLI account.

use kuvo_store::format::Fields;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

const PER_QUERY: usize = 50;

/// Keep one bounded GraphQL read for each group of repository/issue/branch requests.
pub(super) fn batches<T>(requests: &[T]) -> impl Iterator<Item = &[T]> {
    requests.chunks(PER_QUERY)
}

pub(super) fn indexed_query<T>(requests: &[T], field: impl Fn(&T) -> String) -> String {
    use std::fmt::Write;
    let mut query = String::from("query { ");
    for (index, request) in requests.iter().enumerate() {
        let _ = write!(query, "p{index}: {} ", field(request));
    }
    query.push('}');
    query
}

const MAX_BYTES: usize = 8 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(30);

pub(super) struct Answered {
    pub data: Fields,
    pub held: HashSet<String>,
    pub said: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum Unread {
    Missing,
    SignedOut,
    Failed,
}

impl Unread {
    pub fn words(self, computer: &str) -> String {
        match self {
            Self::Missing => format!(
                "Install GitHub CLI on {computer}, then open Settings → Accounts → GitHub for Work Queue."
            ),
            Self::SignedOut => {
                format!("On {computer}, sign in under Settings → Accounts → GitHub for Work Queue.")
            }
            Self::Failed => "gh couldn't reach GitHub just now: try again in a moment.".into(),
        }
    }
}

/// Only file metadata: a CLI account change invalidates cached facts without
/// reading credentials or making an additional GitHub request.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct AccountRevision {
    pub path: Option<std::path::PathBuf>,
    modified: Option<std::time::SystemTime>,
    length: Option<u64>,
    /// A token is set for it, whatever accounts it keeps.
    token: bool,
}

pub(super) fn account_revision() -> AccountRevision {
    use std::{env, path::PathBuf};
    let nonempty = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let path = nonempty("GH_CONFIG_DIR")
        .or_else(|| nonempty("XDG_CONFIG_HOME").map(|dir| dir.join("gh")))
        .or_else(|| {
            if cfg!(windows) {
                nonempty("APPDATA").map(|dir| dir.join("GitHub CLI"))
            } else {
                None
            }
        })
        .or_else(|| {
            nonempty("HOME")
                .or_else(|| nonempty("USERPROFILE"))
                .map(|dir| dir.join(".config/gh"))
        })
        .map(|dir| dir.join("hosts.yml"));
    let metadata = path.as_ref().and_then(|path| std::fs::metadata(path).ok());
    AccountRevision {
        path,
        modified: metadata.as_ref().and_then(|file| file.modified().ok()),
        length: metadata.map(|file| file.len()),
        token: nonempty("GH_TOKEN").or_else(|| nonempty("GITHUB_TOKEN")).is_some(),
    }
}

/// Whether GitHub CLI has an account for github.com here, by its own list or a token set for it. It
/// isn't started to know, so whether GitHub still takes that account isn't.
pub(super) fn lists_account() -> bool {
    let account = account_revision();
    account.token || account.path.is_some_and(|hosts| kuvo_services::github_cli::lists_account(&hosts))
}

async fn collect(pipe: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other("GitHub CLI output is too large"));
    }
    Ok(bytes)
}

pub(super) fn gh(args: &[&str]) -> Result<Command, Unread> {
    kuvo_services::github_cli::command(args).ok_or(Unread::Missing)
}

pub(super) async fn ask(host: &str, query: String) -> Result<Answered, Unread> {
    let rendered = format!("query={query}");
    let mut process = gh(&["api", "graphql", "--hostname", host, "-f", &rendered])?;
    let mut child = process.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Unread::Missing
        } else {
            Unread::Failed
        }
    })?;
    let out = child.stdout.take().expect("GitHub output pipe");
    let err = child.stderr.take().expect("GitHub errors pipe");
    let (out, err) = timeout(TIME, async {
        let (out, err, _) = tokio::try_join!(collect(out), collect(err), child.wait())?;
        Ok::<_, io::Error>((out, err))
    })
    .await
    .map_err(|_| Unread::Failed)?
    .map_err(|_| Unread::Failed)?;
    if let Ok(json) = serde_json::from_slice::<Value>(&out)
        && let Some(data) = json["data"].as_object()
    {
        return Ok(answer_of(data.clone(), &json["errors"]));
    }
    let message = String::from_utf8_lossy(&err).to_ascii_lowercase();
    if ["auth login", "not logged in", "authentication", "http 401"]
        .iter()
        .any(|clue| message.contains(clue))
    {
        Err(Unread::SignedOut)
    } else {
        Err(Unread::Failed)
    }
}

fn answer_of(data: Fields, errors: &Value) -> Answered {
    let mut held = HashSet::new();
    let mut missing = HashSet::new();
    let mut all = false;
    let mut said = None;
    for error in errors
        .as_array()
        .into_iter()
        .flatten()
        .filter(|error| error.is_object())
    {
        let alias = error["path"]
            .as_array()
            .and_then(|path| path.first())
            .and_then(Value::as_str);
        if error["type"] == "NOT_FOUND" {
            if let Some(alias) = alias {
                missing.insert(alias);
            }
            continue;
        }
        if said.is_none() {
            said = error["message"]
                .as_str()
                .map(|line| super::super::store::limit(line, 300));
        }
        if let Some(alias) = alias {
            held.insert(alias.into());
        } else {
            all = true;
        }
    }
    for (alias, value) in &data {
        if all || (value.is_null() && !missing.contains(alias.as_str())) {
            held.insert(alias.clone());
        }
    }
    Answered { data, held, said }
}
