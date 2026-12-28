//! A real reader against a CLI stand-in in a private account, with time supplied by the caller.
//! The owner-box route scenarios cover non-Unix process launches and multi-computer delivery.
#![cfg(unix)]

#[cfg(unix)]
#[path = "../../../test/program.rs"]
mod test_program;

use kuvo_work::session_prs::{Branch, CheckState, PullReader, PullState, ReviewDecision};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

#[test]
fn one_read_for_many_branches_then_only_as_often_as_their_prs_can_change() {
    const CHILD: &str = "KUVO_TEST_PR_READER_CHILD";
    // This executable runs again with a clean environment rather than changing process-wide
    // environment variables in a Rust test runner. The stand-in is the only gh on PATH.
    if let Some(root) = std::env::var_os(CHILD) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(scenario(Path::new(&root)));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let cli = root.path().join("gh");
    test_program::write(&cli, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$KUVO_TEST_PR_READER_CHILD/asked\"\nexec /bin/cat \"$KUVO_TEST_PR_READER_CHILD/answer\"\n").unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("one_read_for_many_branches_then_only_as_often_as_their_prs_can_change")
        .arg("--nocapture")
        .env_clear()
        .env(CHILD, root.path())
        .env("PATH", root.path())
        .env("HOME", root.path())
        .env("TMPDIR", root.path())
        .env("GH_CONFIG_DIR", root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn scenario(root: &Path) {
    let branch = |name: &str| Branch {
        owner: "example".into(),
        repo: "app".into(),
        branch: name.into(),
        created_after_ms: None,
    };
    let main = branch("feature");
    let other = branch("other");
    let mut branches =
        BTreeMap::from([(main.clone(), "one".into()), (other.clone(), "one".into())]);
    let mut reader = PullReader::default();

    let answer = |data: Value| {
        fs::write(root.join("answer"), json!({"data": data}).to_string()).unwrap();
    };
    let requests = || fs::read_to_string(root.join("asked")).unwrap();
    let empty = json!({"pullRequests": {"nodes": []}});
    answer(json!({"p0":empty,"p1":empty}));
    let got = reader.refresh(&branches, 0, "Studio").await;
    assert!(got.pulls.is_empty());
    assert_eq!(got.reason, None);
    let asked = requests();
    assert_eq!(asked.lines().count(), 1);
    assert!(asked.contains(
        r#"p0: repository(owner: "example", name: "app") { pullRequests(headRefName: "feature""#
    ));
    assert!(asked.contains(
        r#"p1: repository(owner: "example", name: "app") { pullRequests(headRefName: "other""#
    ));

    for field in [
        "baseRefName",
        "latestOpinionatedReviews(first: 100)",
        "authorCanPushToRepository",
        "contexts(first: 50)",
        "... on CheckRun { name status conclusion }",
        "... on StatusContext { context state }",
    ] {
        assert!(asked.contains(field), "missing GraphQL field: {field}");
    }

    branches.remove(&other);
    let node = |state: &str, draft: bool, review: &str, mergeable: &str, sha: &str, check: &str| {
        json!({
            "number": 17, "url": "https://github.com/example/app/pull/17",
            "title": "Add feature", "state": state, "isDraft": draft,
            "additions": 12, "deletions": 2,
            "headRefName": "feature", "baseRefName": "main", "headRefOid": sha,
            "headRepositoryOwner": {"login":"example"}, "headRepository":{"nameWithOwner":"example/app"},
            "updatedAt": "2026-12-03T08:00:00Z", "createdAt":"2026-12-02T08:00:00Z",
            "reviewDecision": review, "mergeable": mergeable,
            "latestOpinionatedReviews": {"pageInfo":{"hasNextPage":false},"nodes":[
                {"author":{"login":"alice"},"authorCanPushToRepository":true,"state":"APPROVED","submittedAt":"2026-12-02T09:00:00Z"},
                {"author":{"login":"bob"},"authorCanPushToRepository":true,"state": if review == "CHANGES_REQUESTED" {"CHANGES_REQUESTED"} else if review == "APPROVED" {"APPROVED"} else {"DISMISSED"}, "submittedAt":"2026-12-02T10:00:00Z"}
            ]},
            "commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{
                "nodes":[
                    {"__typename":"CheckRun","name":"build","status":if check == "IN_PROGRESS" {"IN_PROGRESS"} else {"COMPLETED"},"conclusion":if check == "IN_PROGRESS" {Value::Null} else {json!(check)}},
                    {"__typename":"StatusContext","context":"lint","state":if check == "IN_PROGRESS" {"PENDING"} else {check}},
                    {"__typename":"StatusContext","context":"format","state":"SUCCESS"}
                ],
                "checkRunCountsByState":[{"state":check, "count":1}],

                "statusContextCountsByState":if check == "SUCCESS" {json!([{"state":"SUCCESS","count":2}])} else {json!([{"state":"SUCCESS","count":1},{"state":if check == "IN_PROGRESS" {"PENDING"} else {check},"count":1}])}
            }}}}]}
        })
    };
    let response = |node: Value| answer(json!({"p0":{"pullRequests":{"nodes":[node]}}}));
    response(node(
        "OPEN",
        true,
        "REVIEW_REQUIRED",
        "UNKNOWN",
        "first",
        "IN_PROGRESS",
    ));
    assert!(
        reader
            .refresh(&branches, 59_999, "Studio")
            .await
            .pulls
            .is_empty()
    );
    assert_eq!(requests().lines().count(), 1);
    // The agent created a PR in its own terminal. A branch with no PR is still watched.
    let got = reader.refresh(&branches, 60_000, "Studio").await;
    let pull = &got.pulls[&main];
    assert_eq!(pull.state, PullState::Draft);
    let wire = serde_json::to_value(pull).unwrap();
    assert_eq!(wire["baseBranch"], "main");
    assert_eq!(wire["checks"]["pendingNames"], json!(["build", "lint"]));
    assert_eq!(wire["approvalCount"], 1);
    assert!(wire.get("reviewer").is_none());
    assert_eq!(pull.review_decision, Some(ReviewDecision::ReviewRequired));
    assert_eq!(pull.mergeable, None);
    assert_eq!(pull.checks.as_ref().unwrap().state, CheckState::Pending);
    assert_eq!(requests().lines().count(), 2);

    response(node(
        "OPEN",
        false,
        "CHANGES_REQUESTED",
        "CONFLICTING",
        "first",
        "FAILURE",
    ));
    let got = reader.refresh(&branches, 120_000, "Studio").await;
    let pull = &got.pulls[&main];
    assert_eq!(pull.state, PullState::Open);
    let wire = serde_json::to_value(pull).unwrap();
    assert_eq!(wire["checks"]["failedNames"], json!(["build", "lint"]));
    assert_eq!(wire["reviewer"], "bob");
    assert_eq!(wire["approvalCount"], 1);
    assert_eq!(pull.review_decision, Some(ReviewDecision::ChangesRequested));
    assert_eq!(pull.mergeable, Some(false));
    assert_eq!(pull.checks.as_ref().unwrap().state, CheckState::Failing);
    assert_eq!(pull.checks.as_ref().unwrap().failed, 2);
    assert_eq!(pull.checks.as_ref().unwrap().passed, 1);

    // A push refreshes the same branch before the next minute.
    branches.insert(main.clone(), "two".into());
    response(node(
        "OPEN",
        false,
        "APPROVED",
        "MERGEABLE",
        "second",
        "SUCCESS",
    ));
    let got = reader.refresh(&branches, 120_001, "Studio").await;
    let pull = &got.pulls[&main];
    assert_eq!(pull.review_decision, Some(ReviewDecision::Approved));
    let wire = serde_json::to_value(pull).unwrap();
    assert_eq!(wire["reviewer"], "bob");
    assert_eq!(wire["approvalCount"], 2);
    assert!(wire["checks"].get("failedNames").is_none());
    assert!(wire["checks"].get("pendingNames").is_none());
    assert_eq!(pull.mergeable, Some(true));
    assert_eq!(pull.head_sha, "second");
    assert_eq!(pull.checks.as_ref().unwrap().state, CheckState::Passing);
    assert_eq!(pull.checks.as_ref().unwrap().passed, 3);
    assert_eq!(requests().lines().count(), 4);

    // After 30 minutes unchanged, the quiet branch takes a five minute break.
    reader.refresh(&branches, 1_920_001, "Studio").await;
    reader.refresh(&branches, 1_980_001, "Studio").await;
    assert_eq!(requests().lines().count(), 5);
    response(node(
        "MERGED", false, "APPROVED", "UNKNOWN", "second", "SUCCESS",
    ));
    let got = reader.refresh(&branches, 2_220_001, "Studio").await;
    assert_eq!(got.pulls[&main].state, PullState::Merged);
    let got = reader.refresh(&branches, 9_000_000, "Studio").await;
    assert_eq!(got.pulls[&main].state, PullState::Merged);
    assert_eq!(requests().lines().count(), 6);

    // A terminal observation must not prevent later work on this same branch being discovered.
    branches.insert(main.clone(), "three".into());
    response(node(
        "OPEN",
        false,
        "REVIEW_REQUIRED",
        "MERGEABLE",
        "third",
        "SUCCESS",
    ));
    let got = reader.refresh(&branches, 9_000_001, "Studio").await;
    assert_eq!(got.pulls[&main].state, PullState::Open);
    assert_eq!(got.pulls[&main].head_sha, "third");
    assert_eq!(requests().lines().count(), 7);

    // A new worktree reusing this branch name must not inherit an earlier PR.
    branches.clear();
    let mut new_generation = main.clone();
    new_generation.created_after_ms = Some(
        "2026-12-03T00:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond(),
    );
    branches.insert(new_generation.clone(), "four".into());
    let got = reader.refresh(&branches, 9_000_002, "Studio").await;
    assert!(got.pulls.is_empty());
    assert_eq!(requests().lines().count(), 8);
    let mut new_pull = node(
        "OPEN",
        true,
        "REVIEW_REQUIRED",
        "UNKNOWN",
        "fourth",
        "IN_PROGRESS",
    );
    new_pull["createdAt"] = json!("2026-12-03T08:00:00Z");
    new_pull["baseRefName"] = Value::Null;
    new_pull["reviewDecision"] = json!("APPROVED");
    new_pull["latestOpinionatedReviews"]["pageInfo"]["hasNextPage"] = json!(true);
    let contexts = &mut new_pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    *contexts = json!({
        "nodes":[
            {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"FAILURE"},
            {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"CANCELLED"},
            {"__typename":"StatusContext","context":"lint","state":"ERROR"},
            {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"TIMED_OUT"},
            {"__typename":"CheckRun","name":"mac","status":"IN_PROGRESS","conclusion":null},
            {"__typename":"CheckRun","name":"linux","status":"QUEUED","conclusion":null},
            {"__typename":"StatusContext","context":"windows","state":"PENDING"},
            {"__typename":"StatusContext","context":"deploy","state":"EXPECTED"},
            {"__typename":"CheckRun","name":"neutral","status":"COMPLETED","conclusion":"NEUTRAL"},
            {"__typename":"CheckRun","name":"skip","status":"COMPLETED","conclusion":"SKIPPED"}
        ],
        "checkRunCountsByState":[{"state":"FAILURE","count":1},{"state":"CANCELLED","count":1},{"state":"TIMED_OUT","count":1},{"state":"IN_PROGRESS","count":1},{"state":"QUEUED","count":1},{"state":"NEUTRAL","count":1},{"state":"SKIPPED","count":1}],
        "statusContextCountsByState":[{"state":"ERROR","count":1},{"state":"PENDING","count":1},{"state":"EXPECTED","count":1}]
    });
    response(new_pull);
    let got = reader.refresh(&branches, 9_060_002, "Studio").await;
    assert_eq!(got.pulls[&new_generation].head_sha, "fourth");
    let wire = serde_json::to_value(&got.pulls[&new_generation]).unwrap();
    for field in ["baseBranch", "reviewer", "approvalCount"] {
        assert!(wire.get(field).is_none(), "{field} must be omitted");
    }
    assert_eq!(
        wire["checks"],
        json!({"state":"failing","failed":4,"pending":4,"passed":2,
        "failedNames":["build","test","lint"],"pendingNames":["mac","linux","windows"]})
    );
    assert_eq!(
        wire["display"],
        json!({"state":"draft","words":"Draft","also":["4 of 10 checks failing","Checks running"]})
    );
    assert_eq!(requests().lines().count(), 9);

    // Each adjacent priority is exercised with competing facts, through the real reader.
    for (index, (state, draft, review, mergeable, check, expected, words, also)) in [
        (
            "MERGED",
            true,
            "CHANGES_REQUESTED",
            "CONFLICTING",
            "FAILURE",
            "merged",
            "Merged",
            json!([]),
        ),
        (
            "CLOSED",
            true,
            "CHANGES_REQUESTED",
            "CONFLICTING",
            "FAILURE",
            "closed",
            "Closed",
            json!([]),
        ),
        (
            "OPEN",
            true,
            "CHANGES_REQUESTED",
            "CONFLICTING",
            "FAILURE",
            "draft",
            "Draft",
            json!([
                "Conflicts with main",
                "2 of 3 checks failing",
                "Changes requested by bob"
            ]),
        ),
        (
            "OPEN",
            false,
            "CHANGES_REQUESTED",
            "CONFLICTING",
            "FAILURE",
            "conflicts",
            "Conflicts with main",
            json!(["2 of 3 checks failing", "Changes requested by bob"]),
        ),
        (
            "OPEN",
            false,
            "CHANGES_REQUESTED",
            "MERGEABLE",
            "FAILURE",
            "failing",
            "2 of 3 checks failing",
            json!(["Changes requested by bob"]),
        ),
        (
            "OPEN",
            false,
            "CHANGES_REQUESTED",
            "MERGEABLE",
            "IN_PROGRESS",
            "changes-requested",
            "Changes requested by bob",
            json!(["Checks running"]),
        ),
        (
            "OPEN",
            false,
            "APPROVED",
            "MERGEABLE",
            "IN_PROGRESS",
            "running",
            "Checks running",
            json!([]),
        ),
        (
            "OPEN",
            false,
            "APPROVED",
            "MERGEABLE",
            "SUCCESS",
            "approved",
            "Ready to merge",
            json!([]),
        ),
        (
            "OPEN",
            false,
            "REVIEW_REQUIRED",
            "MERGEABLE",
            "SUCCESS",
            "waiting-review",
            "Waiting for review",
            json!([]),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut reader = PullReader::default();
        let mut candidate = node(state, draft, review, mergeable, "fourth", check);
        candidate["createdAt"] = json!("2026-12-03T08:00:00Z");
        response(candidate);
        let got = reader.refresh(&branches, index as i64, "Studio").await;
        let wire = serde_json::to_value(&got.pulls[&new_generation]).unwrap();
        assert_eq!(
            wire["display"],
            json!({"state":expected,"words":words,"also":also}),
            "{expected}"
        );
    }

    // Missing optional facts still have useful words, not empty names.
    let mut candidate = node(
        "OPEN",
        false,
        "CHANGES_REQUESTED",
        "CONFLICTING",
        "fourth",
        "SUCCESS",
    );
    candidate["createdAt"] = json!("2026-12-03T08:00:00Z");
    candidate["baseRefName"] = Value::Null;
    candidate["latestOpinionatedReviews"] = Value::Null;
    response(candidate.clone());
    let got = PullReader::default().refresh(&branches, 0, "Studio").await;
    assert_eq!(
        serde_json::to_value(&got.pulls[&new_generation]).unwrap()["display"],
        json!({"state":"conflicts","words":"Merge conflicts","also":["Changes requested"]})
    );
    candidate["mergeable"] = Value::Null;
    candidate["reviewDecision"] = Value::Null;
    candidate["commits"] = Value::Null;
    response(candidate);
    let got = PullReader::default().refresh(&branches, 0, "Studio").await;
    assert_eq!(
        serde_json::to_value(&got.pulls[&new_generation]).unwrap()["display"],
        json!({"state":"waiting-review","words":"Waiting for review","also":[]})
    );

    // A local account change invalidates even a not-yet-due reading.
    fs::write(root.join("hosts.yml"), "changed account").unwrap();
    test_program::write(
        root.join("gh"),
        "#!/bin/sh\necho 'gh auth login' >&2\nexit 1\n",
    )
    .unwrap();
    let changed = reader.refresh(&branches, 9_060_003, "Studio").await;
    assert!(changed.pulls.is_empty());
    assert!(changed.reason.unwrap().contains("sign in"));

    // A new owner with no CLI has one explanation regardless of branch count.
    fs::rename(root.join("gh"), root.join("gh-disabled")).unwrap();
    let mut missing = PullReader::default();
    let got = missing.refresh(&branches, 0, "Studio").await;
    assert!(got.pulls.is_empty());
    assert!(got.reason.unwrap().contains("Install GitHub CLI"));
    test_program::write(
        root.join("gh"),
        "#!/bin/sh\necho 'gh auth login' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(root.join("gh"), fs::Permissions::from_mode(0o700)).unwrap();
    let mut signed_out = PullReader::default();
    let got = signed_out.refresh(&branches, 0, "Studio").await;
    assert!(got.pulls.is_empty());
    assert!(got.reason.unwrap().contains("sign in"));
}
