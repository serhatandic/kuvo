//! Sessions' pull requests as a computer sends them in its session list (`sessions.pull`,
//! `docs/architecture/session-prs.md`): the PR's facts and the one state it picked to show, in its
//! words, one for each of the nine states.

use serde_json::{Value, json};

#[allow(clippy::too_many_arguments)]
fn pull(number: u32, title: &str, branch: &str, state: &str, review: Option<&str>, checks: Option<Value>, mergeable: Option<bool>, size: (u32, u32), display: (&str, &str, &[&str])) -> Value {
    let mut pull = json!({
        "number": number,
        "url": format!("https://github.com/sam/api/pull/{number}"),
        "title": title,
        "state": state,
        "branch": branch,
        "baseBranch": "main",
        "headSha": "9f2c1d7a4b8e5603a1c2d3e4f5061728394a5b6c",
        "updatedAt": "2026-12-03T09:41:00Z",
        "additions": size.0,
        "deletions": size.1,
        "display": { "state": display.0, "words": display.1, "also": display.2 },
    });
    if let Some(review) = review {
        pull["reviewDecision"] = json!(review);
    }
    if let Some(checks) = checks {
        pull["checks"] = checks;
    }
    if let Some(mergeable) = mergeable {
        pull["mergeable"] = json!(mergeable);
    }
    pull
}

fn checks(state: &str, (pending, failed, passed): (u32, u32, u32)) -> Value {
    json!({ "state": state, "pending": pending, "failed": failed, "passed": passed })
}

/// Open, three of seven checks still running.
pub fn running() -> Value {
    let mut checks = checks("pending", (3, 0, 4));
    checks["pendingNames"] = json!(["build", "integration", "lint"]);
    pull(1482, "Keep the sign-up form’s fields on a taken email", "fix/signup-taken-email", "open", Some("review_required"), Some(checks), Some(true), (86, 12), ("running", "Checks running", &[]))
}

pub fn draft() -> Value {
    pull(1479, "Dark mode for the settings page", "dark-mode-settings", "draft", None, Some(checks("passing", (0, 0, 7))), Some(true), (412, 57), ("draft", "Draft", &[]))
}

pub fn merged() -> Value {
    pull(1461, "Lazy-load images and inline the critical CSS", "lighthouse-90", "merged", Some("approved"), Some(checks("passing", (0, 0, 7))), None, (233, 140), ("merged", "Merged", &[]))
}

/// Two of seven checks failing, and a review asking for changes under it.
pub fn failing() -> Value {
    let mut checks = checks("failing", (0, 2, 5));
    checks["failedNames"] = json!(["unit (node 22)", "e2e / signup"]);
    let mut pull = pull(318, "Rate limits per API key", "rate-limits-per-key", "open", Some("changes_requested"), Some(checks), Some(true), (214, 38), ("failing", "2 of 7 checks failing", &["Changes requested by dana"]));
    pull["reviewer"] = json!("dana");
    pull
}

pub fn changes_requested() -> Value {
    let mut pull = pull(322, "Allow the new dashboard origin in CORS", "cors-dashboard-origin", "open", Some("changes_requested"), Some(checks("passing", (0, 0, 9))), Some(true), (18, 4), ("changes-requested", "Changes requested by dana", &[]));
    pull["reviewer"] = json!("dana");
    pull
}

pub fn approved() -> Value {
    let mut pull = pull(315, "Make the webhook retry test deterministic", "webhook-retry-test", "open", Some("approved"), Some(checks("passing", (0, 0, 9))), Some(true), (31, 19), ("approved", "Ready to merge", &[]));
    pull["reviewer"] = json!("dana");
    pull["approvalCount"] = json!(2);
    pull
}

pub fn waiting_review() -> Value {
    let mut pull = pull(320, "Rotate the session signing keys", "rotate-signing-keys", "open", Some("review_required"), Some(checks("passing", (0, 0, 9))), Some(true), (128, 44), ("waiting-review", "Waiting for review", &[]));
    pull["approvalCount"] = json!(0);
    pull
}

pub fn closed() -> Value {
    pull(309, "Cache the pricing endpoint for a minute", "cache-pricing", "closed", Some("review_required"), Some(checks("passing", (0, 0, 6))), None, (67, 3), ("closed", "Closed", &[]))
}

/// Conflicts with main, with failing checks under it.
pub fn conflicts() -> Value {
    let mut checks = checks("failing", (0, 2, 3));
    checks["failedNames"] = json!(["ios", "android"]);
    pull(87, "Deep links for invite emails", "invite-deep-links", "open", Some("review_required"), Some(checks), Some(false), (156, 22), ("conflicts", "Conflicts with main", &["2 of 5 checks failing"]))
}
