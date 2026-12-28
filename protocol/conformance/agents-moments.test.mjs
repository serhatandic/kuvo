// What a conversation's row says of it from moment to moment, as a bot's face and Background work
// show it (#5223): a bot's turn a wake-up began, a turn stopped on a usage limit or an error until
// you've read it, a retry that goes on a while, and a conversation at work only through its
// subagent. Real: the resident, the coding agents' turns and the session list. Claude stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, test } from "node:test";
import { request, until } from "./adapter.mjs";
import { savedQueue, saveQueue } from "./line.mjs";
import { headers, result, scriptedClaude, streams, texts, toolResult } from "./claude.mjs";

// (Written from the TypeScript box's rules, `link/lists/rule.ts`.)
const box = {};
const bot = id => path.join(box.claude.home, "bots", "bot_moments", "workspace", id);
const project = id => path.join(box.claude.home, "projects", id);
const sessions = {
  ses_botLimit: bot, ses_botError: bot, ses_botWake: bot, ses_botRetry: bot, ses_parentOnly: project,
};

before(async () => {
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

test("a bot's turn that stopped on a usage limit says so until it runs again", { timeout: 90000 }, async () => {
  const id = "ses_botLimit";
  box.claude.script("Do the work", [...words("Starting."), limited, result(["$UUID"], "error_during_execution")]);
  box.claude.script("Try again", [...words("Done."), result(["$UUID"])]);
  await box.claude.prompt(id, "Do the work");
  await box.claude.idles(id, 1);
  const stopped = await row(id, facts => facts.blocked !== undefined, "Its row never said what stopped it.");
  assert.equal(stopped.blocked, "limit", JSON.stringify(stopped));
  assert.equal(stopped.retrying, undefined);
  // Even a direct prompt waits at a live provider limit. The queue above the
  // composer shows the message before it belongs to the transcript.
  const retry = "msg_retryLimit";
  const route = `kuvo/sessions/${id}/queue`;
  const queue = async () => {
    const answer = await request(box.claude.listener, "GET", route + "?items=1", undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  // The session list sees the failed transcript before the queue's event
  // listener necessarily has the stop. Send once the reset is on screen.
  await until(async () => (await queue()).limit?.goesOn === "reset", "The limit banner never appeared.");
  await box.claude.prompt(id, "Try again", { id: retry });
  const paused = await until(async () => {
    const q = await queue();
    return q.items?.some(item => item.id === retry) && q;
  }, "The retry never appeared in the waiting messages.");
  assert.equal(paused.paused, true);
  assert.equal(paused.limit.goesOn, "reset");
  assert.equal(paused.limit.resetsAt, limited.rate_limit_info.resetsAt * 1000);
  assert.deepEqual(paused.items.map(item => [item.id, item.words, item.shownIn]), [[retry, "Try again", "composer"]]);
  const send = paused.items[0].actions.idle.go;
  assert.equal(send.id, "now");
  assert.equal(paused.bar.idle.go.id, "resume");
  assert.equal((await box.claude.rows(id)).some(r => r.id === retry), false);
  await row(id, facts => facts.blocked === "limit" && !facts.running, "It lost the limit while the retry waited.");

  // If the plan changed early, Send Now must use the waiting message itself.
  const sent = await request(box.claude.listener, "POST", `${route}/${retry}/${send.id}`, {}, headers);
  assert.equal(sent.status, 200, sent.text);
  const rows = await box.claude.idles(id, 2);
  assert.deepEqual(rows.filter(r => r.type === "user").map(r => r.text), ["Do the work", "Try again"]);
  assert.equal(rows.find(r => r.id === retry)?.text, "Try again");
  assert.deepEqual(rows.filter(r => r.type === "idle").map(r => r.outcome), ["failed", "succeeded"]);
  assert.equal(texts(rows).at(-1), "Done.");
  await until(async () => {
    const q = await queue();
    return !q.paused && !q.limit && !q.items?.length && !q.waiting?.length;
  }, "The sent retry or its limit stayed in the queue.");
  await row(id, facts => facts.blocked === undefined && !facts.running, "It stayed blocked after it ran again.");
});

test("a bot's turn that failed on an error says it stopped on an error", { timeout: 90000 }, async () => {
  const id = "ses_botError";
  box.claude.script("Break it", [...words("Trying."), result(["$UUID"], "error_during_execution", { errors: ["Something broke."] })]);
  await box.claude.prompt(id, "Break it");
  await box.claude.idles(id, 1);
  const stopped = await row(id, facts => facts.blocked !== undefined, "Its row never said what stopped it.");
  assert.equal(stopped.blocked, "error", JSON.stringify(stopped));
});

// (Every agent's failures come to the box the same way.)
test("the same failure is told once, through a restart too, and a different one, or one after a turn that went well, is told", { timeout: 120000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const id = "ses_failsAgain";
  claude.seed(id, { model: "default" });
  await claude.start();
  let turns = 0;
  const turn = async (text, error) => {
    claude.script(text, [...words("Trying."), error ? result(["$UUID"], "error_during_execution", { errors: [error] }) : result(["$UUID"])]);
    await claude.prompt(id, text);
    await claude.idles(id, ++turns);
  };
  /** The failures told of it, oldest first, once there are `count`. */
  const told = count => until(async () => {
    const answer = await request(claude.listener, "GET", "kuvo/notices", undefined, headers, 20000);
    const failed = answer.json?.notices?.filter(entry => entry.notice.thread === id && entry.notice.category === "failed").map(entry => entry.notice.body);
    return failed?.length >= count && failed;
  }, () => `Not ${count} failures told.\n${claude.log()}`, 30000, 100);

  await turn("First try", "Something broke unexpectedly.");
  assert.equal((await told(1)).length, 1);
  await claude.stop();
  await claude.start();
  await turn("Second try", "Something broke unexpectedly.");
  await turn("Third try", "The tests crashed.");
  const failures = await told(2);
  assert.equal(failures.length, 2, JSON.stringify(failures));
  assert.match(failures[0], /Something broke unexpectedly/);
  assert.match(failures[1], /The tests crashed/);
  await turn("Fourth try");
  await turn("Fifth try", "The tests crashed.");
  assert.equal((await told(3)).length, 3);
});

test("a bot's turn a wake-up began says it's waking while it runs", { timeout: 90000 }, async () => {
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

// (Every agent's retries count.)
test("a bot's turn that retries a while is blocked while it retries, and not once it goes on", { timeout: 90000 }, async () => {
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

test("a conversation whose turn is over while its subagent works is at work only through it", { timeout: 90000 }, async () => {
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

test("a Claude plan reset releases a starter's waiting letters and clears the limit banner", { timeout: 90000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const id = "ses_resetPlan", starter = "ses_resetLead";
  claude.seed(id);
  claude.seed(starter);
  const header = path.join(claude.home, "agents/sessions", id, "session.json");
  const data = JSON.parse(fs.readFileSync(header, "utf8"));
  data.metadata = { kuvo: { startedBy: starter } };
  fs.writeFileSync(header, JSON.stringify(data));
  const listener = await claude.start();
  const base = "kuvo/sessions/" + id;
  const queue = async () => (await request(listener, "GET", base + "/queue", undefined, headers)).json;
  const letter = text => request(listener, "POST", "kuvo/agent-tools",
    { name: "send_message", session: starter, arguments: { to: id, text, delivery: "now" } }, headers);
  // Claude can send a numeric string in a plan event. Its reset is a real clock time.
  const resetsAt = String(Math.floor(Date.now() / 1000) + 20);
  claude.script("Hit the plan limit", [...words("Starting."), { type: "rate_limit_event", rate_limit_info: {
    status: "rejected", rateLimitType: "five_hour", resetsAt, utilization: 1
  } }, result(["$UUID"], "error_during_execution")]);
  await claude.prompt(id, "Hit the plan limit");
  await claude.idles(id, 1);
  const stop = await until(async () => { const q = await queue(); return q.line && q; }, "No stop banner.");
  assert.match(stop.line, /It resets at/);
  assert.doesNotMatch(stop.line, /didn't say when/);
  const first = await letter("First waiting letter.");
  assert.equal(first.status, 200, first.text);
  assert.match(first.json.text, /waits for the reset/);
  assert.match(first.json.text, /It resets at/);
  const second = await letter("Second waiting letter.");
  assert.equal(second.status, 200, second.text);
  assert.equal((await queue()).paused, true);
  assert.equal((await queue()).waiting.length, 2);
  await until(async () => !(await queue()).paused, "The known reset did not resume the queue.", 45000, 50);
  await claude.idles(id, 3);
  const rows = await claude.rows(id);
  assert.deepEqual(rows.filter(r => r.type === "user").slice(-2).map(r => r.text.split("\n\n").at(-1)), ["First waiting letter.", "Second waiting letter."]);
  assert.equal(rows.filter(r => r.type === "idle" && r.outcome === "failed").length, 1);
  const after = await queue();
  assert.equal(after.paused, false);
  assert.equal(after.line, undefined);
});

// What Usage reads of the account goes on a stop with no known reset only once a quarter of an
// hour has passed since it (#5749: what failed at a limit is never sent again at once): before
// that, no reading does, an old one or a fresh one. After it, a fresh reading that says it's over
// does, and one that says it's still used up doesn't. (The quarter of an hour passes as the box
// keeps the stop, set back while it's stopped; a try of its own at that time is left out, as on
// an account where a try could cost money, so only the reading can release it.)
test("a fresh accepted reading releases an unknown-reset Claude plan stop once its floor has passed, and no other reading does", { timeout: 120000 }, async t => {
  const claude = await scriptedClaude({ signedIn: true });
  t.after(() => claude.close());
  const own = claude.env.CLAUDE_CONFIG_DIR ??= path.join(claude.env.HOME, "claude-config");
  fs.mkdirSync(own, { recursive: true });
  fs.writeFileSync(path.join(own, ".claude.json"), JSON.stringify({ oauthAccount: { accountUuid: "fixture-refill", organizationUuid: "fixture-org" } }));
  fs.writeFileSync(path.join(own, ".credentials.json"), JSON.stringify({ claudeAiOauth: { accessToken: "fixture-refill", expiresAt: Date.now() + 3600000 } }));
  // This scenario is specifically about an unavailable reset, even in the
  // complete maker read now made after each turn (325ec30242).
  const meter = used => fs.writeFileSync(path.join(own, "claude-usage.json"), JSON.stringify({
    subscription_type: "max", rate_limits_available: true,
    rate_limits: { five_hour: { utilization: used }, seven_day: { utilization: used } },
  }));
  meter(10);
  const id = "ses_refilled", starter = "ses_refillLead";
  claude.seed(id); claude.seed(starter);
  const header = path.join(claude.home, "agents/sessions", id, "session.json");
  const session = JSON.parse(fs.readFileSync(header, "utf8"));
  session.metadata = { kuvo: { startedBy: starter } };
  fs.writeFileSync(header, JSON.stringify(session));
  let listener = await claude.start();
  const limits = "kuvo/agents/api/kuvo/limits";
  const base = "kuvo/sessions/" + id + "/queue";
  const queue = async () => (await request(listener, "GET", base, undefined, headers)).json;
  const refresh = async used => {
    const r = await request(listener, "POST", limits + "/refresh", {}, headers);
    assert.equal(r.status, 200, r.text);
    await until(async () => {
      const d = (await request(listener, "GET", limits, undefined, headers)).json?.data;
      return !d?.refreshPending && d?.accounts.find(a => a.provider === "claude-code")?.windows?.some(w => w.used === used);
    }, "The fixture plan's reading was not accepted.");
  };
  // An old reading, from before the stop.
  await refresh(.1);
  claude.script("Unknown limit", [result(["$UUID"], "error_during_execution", { result: "Claude AI usage limit reached" })]);
  await claude.prompt(id, "Unknown limit");
  await claude.idles(id, 1);
  const stopped = await until(async () => { const q = await queue(); return q.limit && q; }, "The unknown limit never stopped the queue.");
  // (Nothing tried by itself sooner: on this plan, nothing tried by itself at all.)
  assert.ok(stopped.limit.goesOn === "you" || stopped.limit.checkAt - stopped.limit.since >= 15 * 60_000, JSON.stringify(stopped.limit));
  const letter = await request(listener, "POST", "kuvo/agent-tools",
    { name: "send_message", session: starter, arguments: { to: id, text: "After refill.", delivery: "now" } }, headers);
  assert.equal(letter.status, 200, letter.text);
  assert.equal((await queue()).paused, true, "An older healthy reading must not release the new stop.");
  // A fresh reading that says it's over, before the floor: it still waits.
  meter(20);
  await refresh(.2);
  assert.equal((await queue()).paused, true, "A fresh reading went on before a quarter of an hour had passed.");
  // The account now reads used up; then a quarter of an hour on, as the box keeps the stop.
  meter(100);
  await refresh(1);
  await claude.stop();
  const saved = savedQueue(claude.home, id);
  saved.limitStop.stoppedAt -= 16 * 60_000;
  saved.limitStop.pays = true;
  saveQueue(claude.home, id, saved);
  listener = await claude.start();
  await refresh(1);
  const held = await queue();
  assert.equal(held.paused, true, "A reading that says it's used up released the stop.");
  assert.equal(held.limit?.goesOn, "you", JSON.stringify(held.limit));
  // A fresh reading that says it's over: it goes on, and what waited is sent.
  meter(30);
  await refresh(.3);
  await claude.idles(id, 2);
  assert.equal((await queue()).paused, false);
});

test("a Claude error that prints the reset clock time supplies that time to the queue", { timeout: 60000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const id = "ses_printedReset";
  claude.seed(id);
  const listener = await claude.start();
  const reset = new Date(Math.floor((Date.now() + 120000) / 60000) * 60000);
  const hour = reset.getUTCHours();
  const words = `You've hit your 5-hour limit · resets ${hour % 12 || 12}:${String(reset.getUTCMinutes()).padStart(2, "0")}${hour < 12 ? "am" : "pm"} (UTC)`;
  claude.script("Printed limit", [result(["$UUID"], "error_during_execution", { errors: [words] })]);
  await claude.prompt(id, "Printed limit");
  const rows = await claude.idles(id, 1);
  const failed = rows.filter(r => r.type === "idle" && r.outcome === "failed");
  assert.equal(failed.length, 1);
  assert.equal(failed[0].error.limit?.resetsAt, reset.getTime());
  const queue = await until(async () => {
    const q = (await request(listener, "GET", "kuvo/sessions/" + id + "/queue", undefined, headers)).json;
    return q.line && q;
  }, "The printed usage limit did not stop the queue.");
  assert.match(queue.line, /It resets at/);
  assert.doesNotMatch(queue.line, /didn't say when/);
});
