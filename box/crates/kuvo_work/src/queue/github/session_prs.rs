//! Pull request facts on the owner computer, using Work Queue's GitHub CLI reader.

use super::command;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MINUTE: i64 = 60_000;
const QUIET: i64 = 5 * MINUTE;
const QUIET_AFTER: i64 = 30 * MINUTE;

/// A branch in its own GitHub repository, not another repository's fork of the same name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Branch {
    pub owner: String,
    pub repo: String,
    pub branch: String,
    /// When an isolated worktree was made: an earlier PR belongs to a prior branch generation.
    pub created_after_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PullState {
    fn done(self) -> bool {
        matches!(self, Self::Merged | Self::Closed)
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    ReviewRequired,
    ChangesRequested,
    Approved,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Pending,
    Failing,
    Passing,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Checks {
    pub state: CheckState,
    pub passed: u64,
    pub failed: u64,
    pub pending: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayState {
    Draft,
    Running,
    WaitingReview,
    ChangesRequested,
    Approved,
    Failing,
    Conflicts,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct PullDisplay {
    pub state: DisplayState,
    pub words: String,
    pub also: Vec<String>,
}

impl PullDisplay {
    fn from_facts(
        state: PullState,
        base: Option<&str>,
        review: Option<ReviewDecision>,
        reviewer: Option<&str>,
        checks: Option<&Checks>,
        mergeable: Option<bool>,
    ) -> Self {
        use DisplayState as D;

        let terminal = match state {
            PullState::Merged => Some((D::Merged, "Merged")),
            PullState::Closed => Some((D::Closed, "Closed")),
            _ => None,
        };
        if let Some((state, words)) = terminal {
            return Self {
                state,
                words: words.into(),
                also: vec![],
            };
        }

        // Collect in precedence order. Only ongoing problems become secondary lines;
        // approval and waiting for review are fallback states, not extra problems.
        let mut active = Vec::new();
        if state == PullState::Draft {
            active.push((D::Draft, "Draft".into()));
        }
        if mergeable == Some(false) {
            active.push((
                D::Conflicts,
                base.map_or_else(
                    || "Merge conflicts".into(),
                    |base| format!("Conflicts with {base}"),
                ),
            ));
        }
        if let Some(checks) = checks.filter(|checks| checks.failed > 0) {
            let total = checks
                .passed
                .saturating_add(checks.failed)
                .saturating_add(checks.pending);
            active.push((
                D::Failing,
                format!("{} of {total} checks failing", checks.failed),
            ));
        }
        if review == Some(ReviewDecision::ChangesRequested) {
            active.push((
                D::ChangesRequested,
                reviewer.map_or_else(
                    || "Changes requested".into(),
                    |reviewer| format!("Changes requested by {reviewer}"),
                ),
            ));
        }
        if checks.is_some_and(|checks| checks.pending > 0) {
            active.push((D::Running, "Checks running".into()));
        }
        let mut active = active.into_iter();
        let (state, words) = active.next().unwrap_or_else(|| {
            if review == Some(ReviewDecision::Approved) {
                (D::Approved, "Ready to merge".into())
            } else {
                (D::WaitingReview, "Waiting for review".into())
            }
        });
        Self {
            state,
            words,
            also: active.map(|(_, words)| words).collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullFacts {
    pub display: PullDisplay,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullState,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<ReviewDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Checks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    pub head_sha: String,
    pub updated_at: String,
}

#[derive(Debug, Default)]
pub struct PullReadings {
    pub pulls: BTreeMap<Branch, PullFacts>,
    /// One reason per computer, never a failure row per session.
    pub reason: Option<String>,
}

struct Reading {
    revision: String,
    pull: Option<PullFacts>,
    unchanged_since: i64,
    due: i64,
    withheld: bool,
}

/// Owned by one session inventory task. Call with its current local branches and the last
/// pushed-head identity for each branch. Shared worktrees take one read, and a changed push
/// identity does not wait for the regular freshness deadline.
#[derive(Default)]
pub struct PullReader {
    readings: BTreeMap<Branch, Reading>,
    unavailable: Option<(i64, command::Unread)>,
    account: Option<command::AccountRevision>,
}

impl PullReader {
    pub async fn refresh(
        &mut self,
        branches: &BTreeMap<Branch, String>,
        now: i64,
        computer: &str,
    ) -> PullReadings {
        self.readings
            .retain(|branch, _| branches.contains_key(branch));
        if branches.is_empty() {
            return PullReadings::default();
        }
        let account = command::account_revision();
        if self.account.as_ref() != Some(&account) {
            self.account = Some(account);
            self.readings.clear();
            self.unavailable = None;
        }

        // Checking CLI availability needs no process or network call, even
        // for a terminal-only inventory.
        if let Err(reason) = command::gh(&[]) {
            self.readings.clear();
            self.unavailable = Some((now.saturating_add(QUIET), reason));
            return PullReadings {
                reason: Some(reason.words(computer)),
                ..Default::default()
            };
        }
        if let Some((until, reason)) = self.unavailable {
            if until > now {
                return PullReadings {
                    reason: Some(reason.words(computer)),
                    ..Default::default()
                };
            }
            self.unavailable = None;
        }
        let mut due = branches
            .iter()
            .filter(|(branch, revision)| {
                self.readings
                    .get(*branch)
                    .is_none_or(|read| &read.revision != *revision || now >= read.due)
            })
            .collect::<Vec<_>>();
        // Read older requests first so a growing inventory does not starve earlier rows.
        due.sort_by_key(|(branch, _)| self.readings.get(*branch).map_or(i64::MIN, |read| read.due));

        for part in command::batches(&due) {
            let query = query(part);
            let answer = match command::ask("github.com", query).await {
                Ok(answer) => answer,
                Err(reason) => {
                    // Don't show facts read using credentials we can no longer use. Retry
                    // together, not once per session or once per inventory rebuild.
                    self.readings.clear();
                    self.unavailable = Some((now.saturating_add(QUIET), reason));
                    return PullReadings {
                        reason: Some(reason.words(computer)),
                        ..Default::default()
                    };
                }
            };
            for (index, (branch, revision)) in part.iter().enumerate() {
                let alias = format!("p{index}");
                let found = answer.data.get(&alias);
                let withheld = answer.held.contains(&alias) || found.is_none();
                let pull = if withheld {
                    None
                } else {
                    found.and_then(|found| pull_of(found, branch, revision))
                };
                let unchanged_since = self
                    .readings
                    .get(*branch)
                    .filter(|old| {
                        old.revision == **revision && old.pull == pull && !old.withheld && !withheld
                    })
                    .map_or(now, |old| old.unchanged_since);
                let fresh_for = match &pull {
                    Some(pull) if pull.state.done() => i64::MAX,
                    Some(pull)
                        if pull
                            .checks
                            .as_ref()
                            .is_some_and(|checks| checks.pending > 0) =>
                    {
                        MINUTE
                    }
                    Some(_) if now.saturating_sub(unchanged_since) < QUIET_AFTER => MINUTE,
                    None if withheld => QUIET,
                    Some(_) => QUIET,
                    // A missing PR may appear from the terminal at any time.
                    None => MINUTE,
                };
                self.readings.insert(
                    (*branch).clone(),
                    Reading {
                        pull,
                        revision: (*revision).clone(),
                        unchanged_since,
                        due: now.saturating_add(fresh_for),
                        withheld,
                    },
                );
            }
        }
        PullReadings {
            pulls: self
                .readings
                .iter()
                .filter_map(|(branch, read)| {
                    read.pull
                        .as_ref()
                        .map(|pull| (branch.clone(), pull.clone()))
                })
                .collect(),
            reason: self
                .readings
                .values()
                .any(|read| read.withheld)
                .then(|| command::Unread::Failed.words(computer)),
        }
    }
}

const FIELDS: &str = concat!(
    "number url title state isDraft additions deletions headRefName baseRefName headRefOid ",
    "createdAt updatedAt headRepositoryOwner { login } headRepository { nameWithOwner } ",
    "reviewDecision latestOpinionatedReviews(first: 100) { pageInfo { hasNextPage } ",
    "nodes { author { login } authorCanPushToRepository state submittedAt } } ",
    "mergeable commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 50) { ",
    "nodes { __typename ... on CheckRun { name status conclusion } ... on StatusContext { context state } } ",
    "checkRunCountsByState { state count } statusContextCountsByState { state count } } } } } }"
);

fn query(asks: &[(&Branch, &String)]) -> String {
    let mut result = command::indexed_query(asks, |(ask, _)| {
        format!(
            "repository(owner: {}, name: {}) {{ pullRequests(headRefName: {}, first: 5, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...P }} }} }}",
            json!(ask.owner),
            json!(ask.repo),
            json!(ask.branch)
        )
    });
    result.push_str(&format!(" fragment P on PullRequest {{ {FIELDS} }}"));
    result
}

fn pull_of(found: &Value, ask: &Branch, pushed: &str) -> Option<PullFacts> {
    let nodes = found["pullRequests"]["nodes"].as_array()?;
    let expected_repo = format!("{}/{}", ask.owner, ask.repo);
    let node = nodes.iter().find(|node| {
        node["headRefName"].as_str() == Some(ask.branch.as_str())
            && node["headRepositoryOwner"]["login"]
                .as_str()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&ask.owner))
            && node["headRepository"]["nameWithOwner"]
                .as_str()
                .is_none_or(|repo| repo.eq_ignore_ascii_case(&expected_repo))
            && ((!pushed.is_empty() && node["headRefOid"].as_str() == Some(pushed))
                || ask.created_after_ms.is_none_or(|since| {
                    node["createdAt"]
                        .as_str()
                        .and_then(|date| date.parse::<jiff::Timestamp>().ok())
                        .is_some_and(|made| made.as_millisecond() >= since)
                }))
    })?;
    let state = match node["state"].as_str()? {
        "MERGED" => PullState::Merged,
        "CLOSED" => PullState::Closed,
        "OPEN" if node["isDraft"] == true => PullState::Draft,
        "OPEN" => PullState::Open,
        _ => return None,
    };
    let review_decision = match node["reviewDecision"].as_str() {
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("APPROVED") => Some(ReviewDecision::Approved),
        _ => None,
    };
    let (reviewer, approval_count) = reviews_of(&node["latestOpinionatedReviews"], review_decision);
    let mergeable = match node["mergeable"].as_str() {
        Some("MERGEABLE") => Some(true),
        Some("CONFLICTING") => Some(false),
        _ => None,
    };
    let checks = node["commits"]["nodes"]
        .as_array()
        .and_then(|nodes| nodes.last())
        .and_then(|last| checks_of(&last["commit"]["statusCheckRollup"]["contexts"]));
    let base_branch = nonempty(&node["baseRefName"]);
    let display = PullDisplay::from_facts(
        state,
        base_branch,
        review_decision,
        reviewer.as_deref(),
        checks.as_ref(),
        mergeable,
    );
    Some(PullFacts {
        display,
        number: node["number"].as_u64()?,
        url: node["url"]
            .as_str()
            .filter(|url| url.starts_with("https://github.com/"))?
            .into(),
        title: node["title"].as_str()?.into(),
        state,
        branch: ask.branch.clone(),
        base_branch: base_branch.map(str::to_owned),
        additions: node["additions"].as_u64().unwrap_or_default(),
        deletions: node["deletions"].as_u64().unwrap_or_default(),
        review_decision,
        reviewer,
        approval_count,
        checks,
        mergeable,
        head_sha: node["headRefOid"].as_str()?.into(),
        updated_at: node["updatedAt"].as_str()?.into(),
    })
}

fn checks_of(contexts: &Value) -> Option<Checks> {
    let (mut passed, mut failed, mut pending) = (0u64, 0u64, 0u64);
    for list in ["checkRunCountsByState", "statusContextCountsByState"] {
        for each in contexts[list].as_array().into_iter().flatten() {
            let (Some(state), Some(count)) = (each["state"].as_str(), each["count"].as_u64())
            else {
                continue;
            };
            let side = match check_state(state) {
                CheckState::Passing => &mut passed,
                CheckState::Failing => &mut failed,
                CheckState::Pending => &mut pending,
            };
            *side = side.saturating_add(count);
        }
    }
    let state = if failed > 0 {
        CheckState::Failing
    } else if pending > 0 {
        CheckState::Pending
    } else if passed > 0 {
        CheckState::Passing
    } else {
        return None;
    };
    let mut failed_names = Vec::new();
    let mut pending_names = Vec::new();
    for node in contexts["nodes"].as_array().into_iter().flatten() {
        let (name, state) = match node["__typename"].as_str() {
            Some("CheckRun") => (
                nonempty(&node["name"]),
                if node["status"] == "COMPLETED" {
                    node["conclusion"].as_str()
                } else {
                    node["status"].as_str()
                },
            ),
            Some("StatusContext") => (nonempty(&node["context"]), node["state"].as_str()),
            _ => continue,
        };
        let (Some(name), Some(state)) = (name, state) else {
            continue;
        };
        let names = match check_state(state) {
            CheckState::Failing => &mut failed_names,
            CheckState::Pending => &mut pending_names,
            CheckState::Passing => continue,
        };
        if names.len() < 3 && !names.iter().any(|old| old == name) {
            names.push(name.to_owned());
        }
    }
    Some(Checks {
        state,
        passed,
        failed,
        pending,
        failed_names,
        pending_names,
    })
}

fn check_state(state: &str) -> CheckState {
    match state {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" | "COMPLETED" => CheckState::Passing,
        "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        | "STALE" => CheckState::Failing,
        _ => CheckState::Pending,
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

// GitHub supplies the latest opinionated review per reviewer, rather than a
// history that would count superseded approvals. Its decision is authoritative;
// a matching writer's latest review is a useful attribution, not a branch-rule proof.
fn reviews_of(reviews: &Value, decision: Option<ReviewDecision>) -> (Option<String>, Option<u64>) {
    let Some(nodes) = reviews["nodes"].as_array() else {
        return (None, None);
    };
    // An incomplete page cannot establish the count or the latest reviewer.
    if reviews["pageInfo"]["hasNextPage"] != false
        || nodes
            .iter()
            .any(|review| review["state"].as_str().is_none())
    {
        return (None, None);
    }
    let count = nodes
        .iter()
        .filter(|review| review["state"] == "APPROVED")
        .count() as u64;
    let wanted = match decision {
        Some(ReviewDecision::Approved) => "APPROVED",
        Some(ReviewDecision::ChangesRequested) => "CHANGES_REQUESTED",
        _ => return (None, Some(count)),
    };
    let reviewer = nodes
        .iter()
        .filter(|review| review["state"] == wanted && review["authorCanPushToRepository"] == true)
        .filter_map(|review| {
            let time = review["submittedAt"]
                .as_str()?
                .parse::<jiff::Timestamp>()
                .ok()?;
            Some((time, review))
        })
        .max_by_key(|(time, _)| *time)
        .and_then(|(_, review)| nonempty(&review["author"]["login"]))
        .map(str::to_owned);
    (reviewer, Some(count))
}
