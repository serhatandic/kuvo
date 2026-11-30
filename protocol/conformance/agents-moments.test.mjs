// What a conversation's row says of it from moment to moment, as a bot's face and Background work
// show it (#5223): a bot's turn a wake-up began, a turn stopped on a usage limit or an error until
// you've read it, a retry that goes on a while, and a conversation at work only through its
// subagent. Real: the resident, the coding agents' turns and the session list. Claude stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, test } from "node:test";
import { boxBinary, request, until } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, toolResult } from "./claude.mjs";

const reference = boxBinary().typescript;
// (Written from the reference's rules, `link/lists/rule.ts`: its own bridge doesn't run these
// stand-in turns here, so the cases run against the Rust box only.)
const skip = reference ? "Rust only: the reference's bridge doesn't run these stand-in turns." : false;
const box = {};
const bot = id => path.join(box.claude.home, "bots", "bot_moments", "workspace", id);
const project = id => path.join(box.claude.home, "projects", id);
const sessions = {
  ses_botLimit: bot, ses_botError: bot, ses_botWake: bot, ses_botRetry: bot, ses_parentOnly: project,
};

before(async () => {
  if (skip) return;
  box.claude = await scriptedClaude();
  for (const [id, folder] of Object.entries(sessions)) {
    fs.mkdirSync(folder(id), { recursive: true });
    box.claude.seed(id, { directory: folder(id), model: "default" });
  }
  await box.claude.start();
});
after(async () => box.claude?.close());

/** The session's row in the session list once `wanted` picks it. */
const row = (id, wanted, why) => until(async () => {
  const answer = await request(box.claude.listener, "GET", "kuvo/sessions/list", undefined, headers, 20000);
  const facts = answer.json?.sessions?.[id];
  return facts && wanted(facts) && facts;
}, () => `${why}\n${box.claude.log()}`, 30000);

const words = text => streams("$UUID", [{ type: "text", text }]);
const limited = { type: "rate_limit_event", rate_limit_info: { status: "rejected", rateLimitType: "five_hour", resetsAt: Math.floor(Date.now() / 1000) + 3600 } };

test("a bot's turn that stopped on a usage limit says so until it runs again", { skip, timeout: 90000 }, async () => {
  const id = "ses_botLimit";
  box.claude.script("Do the work", [...words("Starting."), limited, result(["$UUID"], "error_during_execution")]);
  box.claude.script("Try again", [...words("Done."), result(["$UUID"])]);
  await box.claude.prompt(id, "Do the work");
  await box.claude.idles(id, 1);
  const stopped = await row(id, facts => facts.blocked !== undefined, "Its row never said what stopped it.");
  assert.equal(stopped.blocked, "limit", JSON.stringify(stopped));
  assert.equal(stopped.retrying, undefined);
  await box.claude.prompt(id, "Try again");
  await box.claude.idles(id, 2);
  await row(id, facts => facts.blocked === undefined && !facts.running, "It stayed blocked after it ran again.");
});

test("a bot's turn that failed on an error says it stopped on an error", { skip, timeout: 90000 }, async () => {
  const id = "ses_botError";
  box.claude.script("Break it", [...words("Trying."), result(["$UUID"], "error_during_execution", { errors: ["Something broke."] })]);
  await box.claude.prompt(id, "Break it");
  await box.claude.idles(id, 1);
  const stopped = await row(id, facts => facts.blocked !== undefined, "Its row never said what stopped it.");
  assert.equal(stopped.blocked, "error", JSON.stringify(stopped));
});

test("a bot's turn a wake-up began says it's waking while it runs", { skip, timeout: 90000 }, async () => {
  const id = "ses_botWake";
  box.claude.script("[Wake-up] check the build", [...words("Checking."), { until: "wake-ends" }, ...words("Fine."), result(["$UUID"])]);
  await box.claude.prompt(id, "[Wake-up] check the build");
  try {
    await row(id, facts => facts.running && facts.wakeTurn === true, "Its row never said it was waking.");
  } finally {
    box.claude.go("wake-ends");
  }
  await box.claude.idles(id, 1);
  await row(id, facts => !facts.running && facts.wakeTurn === undefined, "It still said it was waking after its turn.");
});

// (The reference heard retries from its own OpenCode engine only; here every agent's count.)
test("a bot's turn that retries a while is blocked while it retries, and not once it goes on", { skip, timeout: 90000 }, async () => {
  const id = "ses_botRetry";
  const retry = attempt => ({ type: "system", subtype: "api_retry", attempt, max_retries: 10, error_status: 529, error: "overloaded" });
  box.claude.script("Keep trying", [retry(1), retry(2), { until: "retry-ends" }, ...words("Through."), { until: "answer-ends" }, result(["$UUID"])]);
  await box.claude.prompt(id, "Keep trying");
  try {
    const retrying = await row(id, facts => facts.retrying === true, "Its row never said it was retrying.");
    assert.equal(retrying.blocked, "error", JSON.stringify(retrying));
    box.claude.go("retry-ends");
    await row(id, facts => facts.running && facts.retrying === undefined && facts.blocked === undefined, "It stayed blocked once it went on.");
  } finally {
    box.claude.go("retry-ends");
    box.claude.go("answer-ends");
  }
  await box.claude.idles(id, 1);
});

test("a conversation whose turn is over while its subagent works is at work only through it", { skip, timeout: 90000 }, async () => {
  const id = "ses_parentOnly";
  const call = "toolu_reviewer";
  box.claude.script("Delegate it", [
    ...streams("$UUID", [{ type: "tool_use", id: call, name: "Agent", input: { description: "Review it", prompt: "Review the diff", subagent_type: "reviewer", run_in_background: true } }]),
    { type: "system", subtype: "task_started", task_id: "ag_review", task_type: "local_agent", description: "Review it", tool_use_id: call, is_backgrounded: true },
    toolResult(call, "Async agent launched successfully."),
    { background: [
      ...streams("$UUID", [{ type: "text", text: "Looks right." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
      { type: "system", subtype: "task_notification", task_id: "ag_review", tool_use_id: call, status: "completed", summary: "Done." },
    ], afterFile: "review-ends" },
    ...words("Reviewer started."),
    result(["$UUID"]),
  ]);
  await box.claude.prompt(id, "Delegate it");
  await box.claude.idles(id, 1);
  try {
    await row(id, facts => facts.running && facts.childOnly === true, "Its row never said it works only through its subagent.");
  } finally {
    box.claude.go("review-ends");
  }
});
