// The subagent panel reads the resident's published owner facts, including a
// child's own child. A real Claude background child changes that publication.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { openLine, readJSON, request, until, write } from "./adapter.mjs";
import { scriptedClaude, streams, toolResult, result, toolCalls } from "./claude.mjs";
import { offShape } from "./match.mjs";

const headers = { "x-kuvo-from": "app" };
test("the subagent panel lists active and finished work and follows it as a child ends", {
  timeout: 60000,
}, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const parent = "ses_main";
  const sonnet = { providerID: "claude-code", id: "claude-sonnet-4-5" };
  const base = Date.now() - 3.5 * 3600000;
  const session = (id, title, parentID, created, updated, outcome, model, metadata) => {
    created += base;
    updated += base;
    // Native saved history for already-finished children, not an engine list.
    claude.seed(id);
    const file = path.join(claude.home, "agents/sessions", id, "session.json");
    const header = readJSON(file);
    Object.assign(header, { title, parentID, time: { created, updated, ...(outcome ? { idle: updated } : {}) }, outcome, model, metadata });
    write(file, JSON.stringify(header));
    if (outcome) write(path.join(path.dirname(file), "messages.json"), JSON.stringify([
      { id: "msg_" + id.slice(4), type: "idle", outcome, time: { created: updated } },
    ]));
  };
  claude.seed(parent, { model: "sonnet" });
  session("ses_explore", "Explore the auth code", parent, 100, 300, "succeeded", sonnet);
  session("ses_tests", "Run the tests", parent, 200, 400, "failed");
  session("ses_nested", "Read the failing test", "ses_tests", 410, 450, "succeeded", undefined, { kuvo: { requestedModel: "gemini-flash" } });
  session("ses_stopped", "Look for flaky tests", parent, 150, 250, "interrupted");
  session("ses_new", "Starting", parent, 700, 700);
  session("ses_part", "Review part", parent, 120, 130, "succeeded", undefined, { kuvo: { reviewPart: { review: "rev_1" } } });
  const call = "toolu_panelChild", task = "panelChild";
  claude.script("Write the migration", [
    ...streams("$UUID", [{ type: "tool_use", id: call, name: "Agent", input: {
      description: "Write the migration", prompt: "Write the migration", subagent_type: "reviewer", run_in_background: true,
    } }]),
    { type: "system", subtype: "task_started", task_id: task, task_type: "local_agent", description: "Write the migration", tool_use_id: call, is_backgrounded: true },
    toolResult(call, "Async agent launched successfully."),
    { background: [
      ...streams("$UUID", [{ type: "text", text: "The migration is done." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
      { type: "system", subtype: "task_notification", task_id: task, tool_use_id: call, status: "completed", summary: "Done." },
    ], afterFile: "migration-finish" },
    ...streams("$UUID", [{ type: "text", text: "The migration child started." }]),
    result(["$UUID"]),
  ]);
  await claude.start();
  await claude.prompt(parent, "Write the migration");
  const parentRows = await claude.idles(parent);
  const active = toolCalls(parentRows).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
  assert.ok(active, JSON.stringify(toolCalls(parentRows)));
  const record = claude.listener;
  await until(async () => {
    const answer = await request(record, "GET", "kuvo/sessions/list", undefined, headers);
    const row = answer.json?.sessions?.[parent];
    return answer.status === 200 && (row?.facts?.subagents ?? row?.subagents)?.includes(active);
  }, "The parent and child list did not arrive");
  const route = "kuvo/work/subagents/" + parent;
  const first = await until(async () => {
    const answer = await request(record, "GET", route, undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    return answer.json.active?.some(row => row.session === active) && answer;
  }, "The real background watcher did not list the running child");
  const since = first.json.active.find(row => row.session === active).since;
  assert.ok(since > 0);
  const oldWords = { startedWords: "3h ago", startedShort: "3h", endedWords: "3h ago", endedShort: "3h" };
  const expected = {
    active: [{ session: active, title: "Write the migration", since, sinceWords: "just now", sinceShort: "now", asking: false, model: "Sonnet", provider: "claude" }],
    done: [
      { session: "ses_nested", title: "Read the failing test", started: base + 410, ended: base + 450, ...oldWords, state: "finished", model: "Gemini Flash (requested)", provider: "google" },
      { session: "ses_tests", title: "Run the tests", started: base + 200, ended: base + 400, ...oldWords, state: "failed" },
      { session: "ses_explore", title: "Explore the auth code", started: base + 100, ended: base + 300, ...oldWords, state: "finished", model: "Claude Sonnet 4.5", provider: "claude" },
      { session: "ses_stopped", title: "Look for flaky tests", started: base + 150, ended: base + 250, ...oldWords, state: "stopped" },
    ],
    // The Activity card's heading over them and its one row.
    words: [{ text: "1 at work" }], rowWords: [{ text: "4 done" }],
    // Its one line in Activity: all it opens, those done too.
    line: { words: [{ text: "1 at work" }], count: 5, mark: "working" },
  };
  const reply = await request(record, "GET", route, undefined, headers);
  assert.equal(reply.status, 200, reply.text);
  assert.equal(offShape("GET", route, reply), null);
  assert.deepEqual(reply.json, expected);
  const stream = await openLine(record, "", route + "/events", headers, 30000);
  t.after(() => stream.close());
  assert.equal(stream.status, 200);
  const lines = stream.frames();
  assert.deepEqual((await lines.next()).value, expected);
  claude.go("migration-finish");
  const final = await claude.idles(active);
  assert.equal(final.at(-1).outcome, "succeeded");
  for await (const line of lines) {
    if (line.done[0]?.session !== active || line.active.length) continue;
    const child = claude.saved(active);
    const ended = child.time.idle ?? child.time.updated;
    assert.ok(ended >= final.at(-1).time.created);
    assert.deepEqual(line.done[0], { session: active, title: "Write the migration", started: child.time.created, startedWords: "just now", startedShort: "now", ended, endedWords: "just now", endedShort: "now", state: "finished", model: "Sonnet", provider: "claude" });
    assert.deepEqual([line.words, line.rowWords], [[], [{ text: "5 done" }]]);
    assert.deepEqual(line.line, { words: [{ text: "all done" }], count: 5 });
    return;
  }
  assert.fail("The followed panel closed before the child ended");
});

// A foreground child is at work while the parent's turn waits on it, and done once it ends: the
// one list the Activity card's Subagents row and the Subagents tab both read (#5601).
test("the subagent panel lists a foreground child at work while its parent waits, then done", {
  timeout: 60000,
}, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const parent = "ses_waits", call = "toolu_foreground";
  claude.seed(parent, { model: "sonnet" });
  claude.script("Look around", [
    ...streams("$UUID", [{ type: "tool_use", id: call, name: "Agent", input: {
      description: "Explore", prompt: "Look around", subagent_type: "Explore",
    } }]),
    ...streams("$UUID", [{ type: "text", text: "Reading." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
    { until: "foreground-finish" },
    toolResult(call, "Done."),
    result(["$UUID"]),
  ]);
  await claude.start();
  await claude.prompt(parent, "Look around");
  const child = await until(async () => toolCalls(await claude.rows(parent)).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID, () => claude.log());
  const route = "kuvo/work/subagents/" + parent;
  const listed = async () => {
    const answer = await request(claude.listener, "GET", route, undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    assert.equal(offShape("GET", route, answer), null);
    return { active: answer.json.active.map(row => row.session), done: answer.json.done.map(row => row.session), words: answer.json.words, row: answer.json.rowWords };
  };
  const running = await until(async () => {
    const now = await listed();
    return now.active.includes(child) && !now.done.includes(child) && now;
  }, "The running foreground child was not listed at work");
  // (None done yet: the row says what the heading does.)
  assert.deepEqual([running.words, running.row], [[{ text: "1 at work" }], [{ text: "1 at work" }]]);
  claude.go("foreground-finish");
  await claude.idles(parent);
  const ended = await until(async () => {
    const now = await listed();
    return now.active.length === 0 && now.done.includes(child) && now;
  }, "The ended foreground child was not listed as done");
  assert.deepEqual([ended.words, ended.row], [[], [{ text: "1 done" }]]);
});
