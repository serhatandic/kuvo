// The subagent panel reads cached owner facts, including a child's own child; it
// follows the same list as activity ends. Stand-in: the session inventory feed.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { openLine, request, until } from "./adapter.mjs";
import { sessionOf } from "./engine.mjs";
import { offShape } from "./match.mjs";

const headers = { "x-kuvo-from": "app" };
test("the subagent panel lists active and finished work and follows it as a child ends", { timeout: 60000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("subagent-panel");
  const directory = here.home;
  const session = (id, title, parent, created, updated, outcome, model, metadata) => ({ ...sessionOf({ id, title, parent, directory, updated }), time: { created, updated, ...(outcome ? { idle: updated } : {}) }, ...(outcome ? { outcome } : {}), ...(model ? { model } : {}), ...(metadata ? { metadata } : {}) });
  const sonnet = { providerID: "anthropic", id: "claude-sonnet-4-5" };
  const active = session("ses_running", "Write the migration", "ses_main", 500, 600, undefined, sonnet);
  here.engine.sessions.push(
    session("ses_main", "Sign-up form", undefined, 1, 900),
    session("ses_explore", "Explore the auth code", "ses_main", 100, 300, "succeeded", sonnet),
    session("ses_tests", "Run the tests", "ses_main", 200, 400, "failed"),
    session("ses_nested", "Read the failing test", "ses_tests", 410, 450, "succeeded", undefined, { kuvo: { requestedModel: "gemini-flash" } }),
    session("ses_stopped", "Look for flaky tests", "ses_main", 150, 250, "interrupted"),
    active,
    session("ses_new", "Starting", "ses_main", 700, 700),
    session("ses_part", "Review part", "ses_main", 120, 130, "succeeded", undefined, { kuvo: { reviewPart: { review: "rev_1" } } }),
  );
  here.engine.running.add(active.id);
  const record = await here.start().ready();
  await until(async () => {
    try {
      const answer = await request(record, "GET", "kuvo/sessions/list", undefined, headers);
      return answer.status === 200 && answer.json.sessions?.ses_main?.subagents?.includes("ses_running");
    } catch { return false; }
  }, "The parent and child list did not arrive");
  const route = "kuvo/work/subagents/ses_main";
  here.engine.emit({ type: "session.updated", data: { sessionID: active.id, info: active } });
  const first = await until(async () => {
    const answer = await request(record, "GET", route, undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    return answer.json.active?.some(row => row.session === active.id) && answer;
  }, "The real background watcher did not list the running child");
  const since = first.json.active.find(row => row.session === active.id).since;
  assert.ok(since > 0);
  const expected = {
    active: [{ session: "ses_running", title: "Write the migration", since, asking: false, model: "Claude Sonnet 4.5" }],
    done: [
      { session: "ses_nested", title: "Read the failing test", started: 410, ended: 450, state: "finished", model: "Gemini Flash (requested)" },
      { session: "ses_tests", title: "Run the tests", started: 200, ended: 400, state: "failed" },
      { session: "ses_explore", title: "Explore the auth code", started: 100, ended: 300, state: "finished", model: "Claude Sonnet 4.5" },
      { session: "ses_stopped", title: "Look for flaky tests", started: 150, ended: 250, state: "stopped" },
    ],
  };
  const reply = await request(record, "GET", route, undefined, headers);
  assert.equal(reply.status, 200, reply.text);
  assert.equal(offShape("GET", route, reply), null);
  assert.deepEqual(reply.json, expected);
  const stream = await openLine(record, "", `${route}/events`, headers, 30000);
  t.after(() => stream.close());
  assert.equal(stream.status, 200);
  const lines = stream.frames();
  assert.deepEqual((await lines.next()).value, expected);
  here.engine.running.delete(active.id);
  active.outcome = "succeeded";
  active.time = { created: 500, updated: 800, idle: 800 };
  here.engine.emit({ type: "session.updated", data: { sessionID: active.id, info: active } });
  here.engine.emit({ type: "session.execution.succeeded", data: { sessionID: active.id } });
  for await (const line of lines) {
    if (line.done[0]?.session !== active.id || line.active.length) continue;
    assert.deepEqual(line.done[0], { session: "ses_running", title: "Write the migration", started: 500, ended: 800, state: "finished", model: "Claude Sonnet 4.5" });
    return;
  }
  assert.fail("The followed panel closed before the child ended");
});
