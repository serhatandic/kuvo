// A turn whose agent's program goes while a call of it runs isn't over: it goes on by itself, in the
// same turn, and never counts as finished before it is.
//
// Real: the box, the programs it holds its agents with. Stand-ins: the agents. (OpenCode:
// agents-opencode.test.mjs.)
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { until, write } from "./adapter.mjs";
import { result, scriptedClaude, stopPids, streams, toolCalls, toolResult } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const id = "ses_cut_call";
const FIRST = "Run the tests";
// (What an agent whose program went is told. Given first: some have the first words after it.)
const ON = "Your previous step was interrupted when your process stopped. Carry on with the user's request and any added messages from where you left off; check what already happened before repeating any actions.";
const says = (rows, words) => JSON.stringify(rows.filter(row => row.type === "assistant").at(-1) ?? "").includes(words);
const running = rows => toolCalls(rows).some(call => call.state?.status === "running");

/** A conversation that may use every tool without asking. */
function seed(fixture, ...agent) {
  const directory = path.join(fixture.home, "projects", id);
  write(path.join(directory, "notes.txt"), "");
  const options = { directory, permissions: [], metadata: { kuvo: { applied: "fullAccess" } } };
  if (typeof agent[0] === "string") fixture.seed(id, agent[0], options);
  else fixture.seed(id, { ...options, ...agent[0] });
}

const agents = {
  "Claude Code": async () => {
    const claude = await scriptedClaude();
    seed(claude, { model: "default" });
    claude.script(ON, [...streams("$UUID", [{ type: "text", text: "The tests pass." }]), result(["$UUID"])]);
    claude.script(FIRST, [...streams("$UUID", [{ type: "tool_use", id: "toolu_run", name: "Bash", input: { command: "make test" } }]), { until: "go" }, toolResult("toolu_run", "ok"), result(["$UUID"])]);
    return claude;
  },
  Codex: async () => {
    const codex = await scriptedCodex();
    seed(codex);
    codex.script(ON, [["item/completed", { item: { type: "agentMessage", id: "over", text: "The tests pass." } }]]);
    codex.script(FIRST, [["item/started", { item: { type: "commandExecution", id: "run", command: "make test", cwd: "/", status: "inProgress", commandActions: [] } }], { until: "go" }]);
    return codex;
  },
  "Grok Build": async () => {
    const grok = await scriptedCursor({ signedIn: true });
    seed(grok);
    grok.script(ON, { steps: [{ type: "text-delta", text: "The tests pass." }], result: { status: "finished" } });
    grok.script(FIRST, { steps: [{ type: "tool-call-started", callId: "run", toolCall: { type: "shell", args: { command: "make test" } } }, { until: "go" }], result: { status: "finished" } });
    return grok;
  },
  Antigravity: async () => {
    const acp = await scriptedAcp();
    seed(acp, providers.agy);
    acp.script(ON, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "The tests pass." } } }]);
    acp.script(FIRST, [{ update: { sessionUpdate: "tool_call", toolCallId: "run", name: "run_command", kind: "execute", title: "make test", status: "in_progress", rawInput: { CommandLine: "make test" } } }, { until: "go" }]);
    return acp;
  },
};

for (const [agent, make] of Object.entries(agents)) {
  test(`${agent}: its program gone while a call runs, the turn goes on by itself and isn't finished before`, { timeout: 90000, skip: process.platform === "win32" && "The programs are ended by a signal." }, async t => {
    const fixture = await make();
    t.after(() => fixture.close());
    await fixture.start();
    await fixture.prompt(id, FIRST);
    await until(async () => running(await fixture.rows(id)), () => "Its call never ran: " + fixture.log().slice(-2000), 30000);
    const pid = fixture.heard().findLast(line => JSON.stringify(line).includes(FIRST)).pid;
    await stopPids([pid]);
    const rows = await fixture.idles(id);
    const ends = rows.filter(row => row.type === "idle");
    assert.deepEqual(ends.map(row => row.outcome), ["succeeded"], JSON.stringify(ends));
    assert.ok(says(rows, "The tests pass."), "It counted as finished before it was: " + JSON.stringify(rows.slice(-3)));
    assert.equal(rows.filter(row => row.type === "user").length, 1);
    assert.notEqual(toolCalls(rows)[0].state.status, "running");
  });
}

test("Antigravity: a long call in a turn it begins by itself doesn't end that turn", { timeout: 120000 }, async t => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  seed(acp, providers.agy);
  const call = { toolCallId: "run", name: "run_command", kind: "execute", title: "make test", rawInput: { CommandLine: "make test" } };
  acp.script(FIRST, [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Later." } } },
    { own: { until: "later", steps: [
      { update: { sessionUpdate: "tool_call", ...call, status: "in_progress" } }, { until: "go" },
      { update: { sessionUpdate: "tool_call_update", ...call, status: "completed" } },
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "The tests pass." } } },
    ] } },
  ]);
  await acp.start();
  await acp.prompt(id, FIRST);
  await acp.idles(id);
  acp.go("later");
  await until(async () => running(await acp.rows(id)), "Its own call never ran", 30000);
  // (Longer than a turn of its own may say nothing: 20 s.)
  await new Promise(done => setTimeout(done, 25000));
  const rows = await acp.rows(id);
  assert.ok(running(rows) && rows.filter(row => row.type === "idle").length === 1, "The turn ended while its call ran: " + JSON.stringify(rows.slice(-2)));
  acp.go("go");
  // (Then that long after its last word.)
  let over;
  await until(async () => (over = await acp.rows(id)).filter(row => row.type === "idle").length === 2, "Its own turn never ended", 40000);
  assert.ok(says(over, "The tests pass."));
});

test("Antigravity: its program gone while a call of a turn it began by itself runs, that turn is over", { timeout: 90000, skip: process.platform === "win32" && "The programs are ended by a signal." }, async t => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  seed(acp, providers.agy);
  const call = { toolCallId: "run", name: "run_command", kind: "execute", title: "make test", rawInput: { CommandLine: "make test" } };
  acp.script(FIRST, [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Later." } } },
    { own: { until: "later", steps: [{ update: { sessionUpdate: "tool_call", ...call, status: "in_progress" } }, { until: "never" }] } },
  ]);
  await acp.start();
  await acp.prompt(id, FIRST);
  await acp.idles(id);
  acp.go("later");
  await until(async () => running(await acp.rows(id)), "Its own call never ran", 30000);
  await stopPids([acp.heard().findLast(line => JSON.stringify(line).includes(FIRST)).pid]);
  const rows = await until(async () => {
    const rows = await acp.rows(id);
    return rows.filter(row => row.type === "idle").length >= 2 && !running(rows) && rows;
  }, "Its turn stayed open though its program is gone", 30000);
  t.diagnostic(JSON.stringify(rows.filter(row => row.type === "idle")[1]));
});
