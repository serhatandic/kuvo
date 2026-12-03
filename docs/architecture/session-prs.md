# A session's pull request

A computer reads GitHub for the sessions whose folders it holds. The client
never calls GitHub, and the main computer never reads another computer's Git
repository. The `sessions.pull` feature means that a computer supplies the
following optional facts in its session list and session detail.

## Answers

- `GET kuvo/sessions/list` and its `/events` feed: the session row's `branch`
  (local branch) and `pull`.
- `GET kuvo/setup/sessions/list/events`: the same fields in the merged rows,
  supplied by the owning computer through the existing setup list and list
  delta. A computer that's away has its last reported facts, not live facts.
- `GET kuvo/agents/api/session/<id>`: the same fields within `data`, including
  when a peer forwards the session read to its owner.

The `pull` object has:

| Field | Meaning |
| --- | --- |
| `number`, `url`, `title` | PR number, GitHub page and title |
| `state` | `open`, `draft`, `merged`, `closed` |
| `branch`, `baseBranch` | GitHub head branch (can differ from the local branch), and target branch if known |
| `reviewDecision` | `review_required`, `changes_requested`, `approved`, or omitted if unknown |
| `reviewer` | Login of the latest opinionated review by a writer matching GitHub's current approval or changes-requested decision, omitted if unknown |
| `approvalCount` | Integer count of latest opinionated reviews that are approvals (including non-writers); omitted if the list is incomplete |
| `checks` | `state` (`pending`, `failing`, `passing`) and integer counts `pending`, `failed`, `passed`; optional string arrays `failedNames`, `pendingNames` of up to three distinct names each |
| `mergeable` | true for mergeable, false for conflicts, omitted while GitHub doesn't know |
| `display` | Owner-chosen state, words and other active problems (see below) |
| `headSha`, `updatedAt` | GitHub head commit OID and PR update time (ISO 8601) |
| `additions`, `deletions` | PR size from GitHub |

The owner supplies `display: { state, words, also }` whenever it finds a PR.
Clients draw the single state and its words without choosing their own priority.
The first applicable state wins, in this order:

- `merged` or `closed`: “Merged” or “Closed”
- `draft`: “Draft”
- `conflicts`: “Conflicts with main” (or “Merge conflicts” without a target)
- `failing`: “2 of 7 checks failing” (using the actual counts)
- `changes-requested`: “Changes requested by dana” (or “Changes requested”)
- `running`: “Checks running”
- `approved`: “Ready to merge”
- `waiting-review`: “Waiting for review” (also the fallback for unknown review decision)

`also` is an array of words for other active problems, in the same priority
order: conflicts, failing checks, requested changes and running checks. It
never repeats the primary state, includes no positive status, and is empty for
merged or closed PRs. It may be empty on any PR. Older computers may omit the
whole display object. “Ready to merge” is a summary of the available facts,
not a guarantee that GitHub will permit merging.

Skipped and neutral checks pass; cancelled, timed out, stale and unsuccessful
checks fail. Any failure makes the aggregate failing; otherwise a pending check
makes it pending. No checks is not passing: the object is omitted. Approval,
passing checks and mergeability are separate facts, not a promise of permission
to merge. GitHub computes the review decision; the named reviewer is a matching
writer, not proof that one particular review satisfied all branch rules. Dismissed
and superseded approvals are not counted. A known empty review list gives zero
approvals. Optional facts are omitted, never null.

A non-Git or detached session, unsupported remote, or no PR has no `pull`.
Missing GitHub CLI, missing sign-in or a failed read gives no newly read PR
facts and one plain explanation in the list's optional `pullReasons` map, keyed
by computer id (`here` in a local list). On each answer this map replaces the
previous map, including when absent. No error is attached to each session.
On older computers the fields are absent; older clients may ignore them.

## Identity and freshness

The owner inspects local Git only, through the same guarded Git runner as
Changes. A known push-tracking branch takes precedence. Otherwise use the local branch
name on its upstream remote (not the upstream branch itself), or
`origin/<local-branch>`. Only github.com same-repository PRs are discovered:
the remote repository and head repository/name must agree; a fork with a
same-named branch is not a match. The latest matching PR is chosen. When a
linked worktree's creation time is available, older PRs are excluded unless
their head matches the locally known pushed commit. This permits checking out
an existing pushed branch in a new worktree without adopting an unrelated
earlier PR on a reused name.

Independent, unarchived sessions on the same checkout inherit that checkout's
current branch; sessions sharing a branch share its query. This is branch
discovery, not an explicit historical relationship: changing branch changes
the association, and an agent's terminal-created PR is picked up without its
having used Kuvo's PR creation route. Explicit stored links, forks with another
base repository, enterprise hosts, and permanently saved PR relationships are
not part of this contract.

One owner task keeps these facts ready without starting an agent. It uses Work
Queue's existing GitHub CLI account, GraphQL transport, query batching and
error handling. A query has up to 50 branch aliases, deduplicated by repository,
branch and known worktree generation. The local ref/config watches refresh
a changed tracking ref or branch promptly, coalescing writes from one Git
operation. A remote-only change (including a PR made in a terminal without a
push) is discovered by the periodic read.

- Active or missing PR: approximately one minute between reads.
- Open/draft, unchanged for 30 minutes and no pending checks: five minutes.
- Observed merged/closed: do not poll again while the branch/push identity
  stays the same. A new local push or branch can represent new work.
- CLI/host failure: one five-minute backoff for the owner, not one per row.
- A terminal-only inventory makes no periodic network sign-in checks. A local
  CLI account-file change invalidates the cached facts on the next owner
  refresh; it does not read the file or its credentials. Removing the CLI
  itself clears facts. Token revocation without any local account-file change
  is seen on the next actual GitHub read.
- At resident restart, re-read the current branches using the current CLI
  account; don't present the saved local list's previous PR facts as fresh.

For N due distinct branches on one owner, this costs ceil(N/50) GraphQL CLI
requests, not N processes. Forty active branches use about one request per
minute, 60/hour, while forty quiet branches use about 12/hour. The same query reads the first 50
check contexts and first 100 latest opinionated
reviews for each candidate PR; there are no additional CLI requests or pagination.
Names are examples from that bounded page, while counts still cover all checks.
If the review page is incomplete, reviewer and approval count are omitted.
GraphQL points and response sizes can increase; request counts do not. Local Git
reads and filesystem watches do not send anything to GitHub.

The older TypeScript `sessions.glance` additional account, waiting and local
diff facts are not being reintroduced as a separate route: those facts are
already served independently. The original PR size, state and check counts
are retained, with the fields above added. No TS box behaviour changes.
