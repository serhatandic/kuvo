// Where a message sent while an agent works stands in its conversation: right where the agent read
// it. What the agent was still saying as it got the message stays above it, and what it says to it
// comes below, live and read again later. Each agent tells it its own way; the stand-ins say it as
// they do. The resident, its queue and all its adapters run for real.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { headers, result, scriptedClaude, stopFixtureHolders, streams, texts, toolCalls, toolResult } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { savedLine } from "./line.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

const id = "ses_place", sent = "msg_place", question = "And what about the tests?";
const early = "Almost through the build.", answer = "The tests are next.";

/** The conversation, a line a row: what's yours by its words, a step by its text. */
const shape = rows => rows.flatMap(row => {
  if (row.type === "user") return ["> " + row.text.split("\n").at(-1)];
  if (row.type === "assistant") return texts([row]).join("").trim() ? [texts([row]).join("").trim()] : [];
  return row.type === "idle" ? [row.outcome ?? "idle"] : [];
});
const send = async (fixture, words = question, message = sent) => {
  const answered = await request(fixture.listener, "POST", `kuvo/sessions/${id}/send`, { id: message, words, delivery: "steer" }, headers);
  assert.equal(answered.status, 200, answered.text);
};
const queued = async fixture => (await request(fixture.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers)).json?.items ?? [];
const says = (fixture, words) => until(async () => texts(await fixture.rows(id)).join("").includes(words), `It never said ${words}`, 20000);
/** Nothing takes it back any more. */
const given = item => item.on === "engine" && item.actions && !item.actions.running.go && !item.actions.running.menu?.length;
// Controls lock while the call is in flight. For a cut after acceptance,
// wait for the durable acknowledgement as well.
const accepted = (fixture, session) => until(
  () => savedLine(fixture.home, session).some(input => input.id === sent && input.steerReceipt?.taken),
  "Kuvo never saved the agent's acknowledgement",
);
/** Its agent has it and hasn't read it: drawn in the conversation, with nothing to press. */
async function waits(fixture) {
  let items;
  const item = await until(async () => (items = await queued(fixture)).find(item => item.id === sent && given(item)),
    () => `The turn never had the message: ${JSON.stringify(items)}`, 20000);
  assert.equal(item.shownIn, "conversation");
  assert.deepEqual([item.actions.running.go, item.actions.running.menu], [undefined, []]);
  assert.ok(!(await fixture.rows(id)).some(row => row.id === sent), "It's in the conversation before its agent read it");
}
/** (The list answers with what it last knew while it reads again.) */
const empties = fixture => until(async () => (await queued(fixture)).length === 0, "Something still waits in the queue", 5000);
async function ends(fixture, wanted) {
  const rows = await fixture.idles(id);
  assert.deepEqual(shape(rows), wanted);
  assert.equal(rows.filter(row => row.id === sent).length, 1);
  await empties(fixture);
}
const words = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
const folder = fixture => {
  const directory = path.join(fixture.home, "projects", id);
  write(path.join(directory, "notes.txt"), "");
  return { directory };
};

test("Claude Code: a message stands where it says it takes it up", { timeout: 90000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  claude.seed(id, { ...folder(claude), model: "default" });
  const lifecycle = (uuid, state) => ({ type: "command_lifecycle", command_uuid: uuid, state, session_id: "$SESSION" });
  claude.script("Build it", [
    lifecycle("$UUID", "started"),
    ...streams("$UUID", [{ type: "text", text: "Working." }]),
    { wait: "user" }, lifecycle("$UUID2", "queued"), { until: "early" },
    ...streams("$UUID", [{ type: "text", text: early }]),
    lifecycle("$UUID2", "started"),
    ...streams("$UUID", [{ type: "text", text: answer }]),
    result(["$UUID", "$UUID2"]),
  ]);
  await claude.start();
  await claude.prompt(id, "Build it");
  await says(claude, "Working.");
  await send(claude);
  await waits(claude);
  claude.go("early");
  await ends(claude, ["> Build it", "Working.", early, "> " + question, answer, "succeeded"]);
});

test("Claude Code: from one that doesn't say so, after the step under way and its tools", { timeout: 90000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  claude.seed(id, { ...folder(claude), model: "default" });
  const step = streams("$UUID", [{ type: "text", text: early }, { type: "tool_use", id: "toolu_make", name: "Bash", input: { command: "true" } }]);
  // (It has the message in the middle of the step's words.)
  const middle = step.findIndex(frame => frame.type === "assistant");
  claude.script("Build it", [
    ...step.slice(0, middle), { wait: "user" }, { until: "early" }, ...step.slice(middle),
    toolResult("toolu_make", "ok"),
    ...streams("$UUID", [{ type: "text", text: answer }]),
    result(["$UUID", "$UUID2"]),
  ]);
  await claude.start();
  await claude.prompt(id, "Build it");
  await says(claude, early);
  await send(claude);
  await waits(claude);
  claude.go("early");
  await ends(claude, ["> Build it", early, "> " + question, answer, "succeeded"]);
});

for (const restarts of [false, true]) {
  test(`Codex: a message stands where it says it reads it${restarts ? ", also as Kuvo starts again meanwhile" : ""}`, { timeout: 120000 }, async t => {
    const codex = await scriptedCodex();
    t.after(() => codex.close());
    codex.seed(id, folder(codex));
    const said = (item, text) => ["item/completed", { item: { type: "agentMessage", id: item, text } }];
    codex.script("Build it", [
      { names: true }, said("working", "Working."), { until: "early" }, said("early", early), { reads: true }, said("answer", answer),
    ]);
    await codex.start();
    await codex.prompt(id, "Build it");
    await says(codex, "Working.");
    await send(codex);
    await waits(codex);
    if (restarts) {
      await codex.crash();
      await codex.start();
      await waits(codex);
    }
    codex.go("early");
    const rows = await codex.idles(id);
    assert.deepEqual(shape(rows).slice(-3), ["> " + question, answer, "succeeded"], JSON.stringify(shape(rows)));
    assert.ok(shape(rows).slice(0, -3).join(" ").endsWith(early), JSON.stringify(shape(rows)));
    assert.equal(rows.filter(row => row.id === sent).length, 1);
    assert.equal(codex.sent("turn/steer").length, 1);
    await empties(codex);
  });
}

test("Codex: a message its turn never read is told to the next, once", { timeout: 120000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  codex.seed(id, folder(codex));
  const said = (item, text) => ["item/completed", { item: { type: "agentMessage", id: item, text } }];
  // (First: the next turn is told the one before too.)
  codex.script("Go on", [said("answer", answer)]);
  codex.script("Build it", [{ names: true }, said("working", "Working."), { until: "never" }]);
  await codex.start();
  await codex.prompt(id, "Build it");
  await says(codex, "Working.");
  await send(codex);
  await waits(codex);
  await accepted(codex, id);
  // Codex's history on disk, without a message it had only in memory.
  const { threadId, expectedTurnId } = codex.sent("turn/steer")[0].params;
  codex.go(`codex-steered-${threadId}.json`, JSON.stringify({ id: expectedTurnId, status: "interrupted", items: [
    { type: "userMessage", id: "first", clientId: "its-own", content: [] },
  ] }));
  await codex.stop();
  await codex.start();
  // (Above or below the stop, as the turn's end was written before Kuvo went or after it came back.)
  let stopped;
  await until(async () => (stopped = shape(await codex.rows(id))).length === 4, "It was never in the conversation", 20000);
  assert.deepEqual(stopped.toSorted(), ["> Build it", "Working.", "> " + question, "interrupted"].toSorted());
  await empties(codex);
  await codex.prompt(id, "Go on");
  const all = await codex.idles(id, 2);
  assert.deepEqual(shape(all), [...stopped, "> Go on", answer, "succeeded"]);
  assert.equal(all.filter(row => row.id === sent).length, 1);
  const told = codex.sent("turn/start").map(each => JSON.stringify(each.params.input)).filter(input => input.includes(question));
  assert.equal(told.length, 1, "The next turn is told it, once");
  await empties(codex);
});

test("Codex: a message sent before a Stop, and never read, is told to the next turn, once", { timeout: 60000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  codex.seed(id, folder(codex));
  const said = (item, text) => ["item/completed", { item: { type: "agentMessage", id: item, text } }];
  codex.script("Go on", [said("answer", answer)]);
  codex.script("Build it", [{ names: true }, said("working", "Working."), { until: "never" }]);
  await codex.start();
  await codex.prompt(id, "Build it");
  await says(codex, "Working.");
  await send(codex);
  await waits(codex);
  await codex.interrupt(id);
  const stopped = ["> Build it", "Working.", "> " + question, "interrupted"];
  assert.deepEqual(shape(await codex.idles(id)), stopped);
  await empties(codex);
  await codex.prompt(id, "Go on");
  assert.deepEqual(shape(await codex.idles(id, 2)), [...stopped, "> Go on", answer, "succeeded"]);
  const told = codex.sent("turn/start").map(each => JSON.stringify(each.params.input)).filter(input => input.includes(question));
  assert.equal(told.length, 1, "The next turn is told it, once");
});

test("Codex: a message to a subagent stands where the subagent reads it", { timeout: 90000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  codex.seed(id, folder(codex));
  const native = "native-place-child", turn = "child-place-turn", lane = { threadId: native, turnId: turn };
  const call = { type: "collabAgentToolCall", id: "spawn-place", tool: "spawnAgent", prompt: "Read it", receiverThreadIds: [native], status: "inProgress" };
  const said = (item, text) => ["item/completed", { ...lane, item: { type: "agentMessage", id: item, text } }];
  codex.script("Delegate it", [
    ["item/started", { item: call }], { spawn: native, direct: true, turn }, ["turn/started", { threadId: native, turn: { id: turn } }],
    ["item/started", { ...lane, item: { type: "userMessage", id: "child-own", clientId: "its-own", content: [] } }], said("child-working", "Working."),
    { background: [
      said("child-early", early), ["item/started", { ...lane, item: { type: "userMessage", id: "child-sent", clientId: sent, content: [] } }], said("child-answer", answer),
      ["turn/completed", { threadId: native, turn: { id: turn, status: "completed" } }],
    ], afterFile: "early" },
    ["item/completed", { item: { ...call, status: "completed" } }],
    ["item/completed", { item: { type: "agentMessage", id: "parent-finished", text: "Reader started." } }],
  ]);
  await codex.start();
  await codex.prompt(id, "Delegate it");
  const child = toolCalls(await codex.idles(id)).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
  assert.ok(child);
  const rows = () => codex.rows(child);
  await until(async () => texts(await rows()).join("").includes("Working."), "The subagent never spoke");
  const answered = await request(codex.listener, "POST", `kuvo/sessions/${child}/send`, { id: sent, words: question, delivery: "steer" }, headers);
  assert.equal(answered.status, 200, answered.text);
  await until(() => codex.sent("turn/steer").some(each => each.params.threadId === native), "It never went to the subagent");
  assert.ok(!(await rows()).some(row => row.id === sent), "It's in the conversation before the subagent read it");
  codex.go("early");
  const all = await codex.idles(child);
  assert.deepEqual(shape(all), ["> Read it", "Working." + early, "> " + question, answer, "succeeded"], JSON.stringify(shape(all)));
  assert.equal(all.filter(row => row.id === sent).length, 1);
});

test("Codex: a message a subagent never read is given to its next turn", { timeout: 90000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  codex.seed(id, folder(codex));
  const native = "native-unread-child", turn = "child-unread-turn", lane = { threadId: native, turnId: turn };
  const call = { type: "collabAgentToolCall", id: "spawn-unread", tool: "spawnAgent", prompt: "Read it", receiverThreadIds: [native], status: "inProgress" };
  codex.script("Delegate it", [
    ["item/started", { item: call }], { spawn: native, direct: true, turn }, ["turn/started", { threadId: native, turn: { id: turn } }],
    ["item/started", { ...lane, item: { type: "userMessage", id: "child-own", clientId: "its-own", content: [] } }],
    ["item/completed", { ...lane, item: { type: "agentMessage", id: "child-working", text: "Working." } }],
    // It's stopped with the message in hand.
    { background: [["turn/completed", { threadId: native, turn: { id: turn, status: "interrupted" } }]], afterFile: "stopped" },
    ["item/completed", { item: { ...call, status: "completed" } }],
    ["item/completed", { item: { type: "agentMessage", id: "parent-finished", text: "Reader started." } }],
  ]);
  codex.script("Go on", [{ names: true }, { untilTold: true }, { reads: true }, ["item/completed", { item: { type: "agentMessage", id: "child-both", text: "Both then." } }]]);
  codex.script("Once more", [{ names: true }, ["item/completed", { item: { type: "agentMessage", id: "child-more", text: "Again." } }]]);
  await codex.start();
  await codex.prompt(id, "Delegate it");
  const child = toolCalls(await codex.idles(id)).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
  assert.ok(child);
  const post = async (message, words) => {
    const answered = await request(codex.listener, "POST", `kuvo/sessions/${child}/send`, { id: message, words, delivery: "steer" }, headers);
    assert.equal(answered.status, 200, answered.text);
  };
  const steers = () => codex.sent("turn/steer").filter(each => each.params.threadId === native && each.params.clientUserMessageId === sent);
  await until(async () => texts(await codex.rows(child)).join("").includes("Working."), "The subagent never spoke");
  await post(sent, question);
  await until(() => steers().length === 1, "It never went to the subagent");
  await accepted(codex, child);
  codex.go("stopped");
  const stopped = ["> Read it", "Working.", "> " + question, "interrupted"];
  assert.deepEqual(shape(await codex.idles(child)), stopped);
  await post("msg_goOn", "Go on");
  const all = await codex.idles(child, 2);
  assert.deepEqual(shape(all), [...stopped, "> Go on", "Both then.", "succeeded"]);
  assert.equal(steers().length, 2, "Its next turn never had it");
  assert.match(JSON.stringify(steers()[1].params.input), new RegExp(question.replace("?", "\\?")));
  // It read it then: the one after isn't given it.
  await post("msg_onceMore", "Once more");
  assert.deepEqual(shape(await codex.idles(child, 3)), [...stopped, "> Go on", "Both then.", "succeeded", "> Once more", "Again.", "succeeded"]);
  assert.equal(steers().length, 2);
});

test("Grok Build: a message stands where its turn has it, and one held for a long step goes once", { timeout: 120000 }, async t => {
  const cursor = await scriptedCursor({ signedIn: true });
  t.after(() => cursor.close());
  cursor.seed(id, folder(cursor));
  await cursor.start();
  cursor.script("Build it", { steps: [
    { type: "text-delta", text: "Working." }, { until: "early" }, { type: "text-delta", text: " " + early },
    { until: "ends" },
  ] });
  cursor.script(question, { steps: [{ until: "read" }, { type: "text-delta", text: answer }] });
  await cursor.prompt(id, "Build it");
  await says(cursor, "Working.");
  await send(cursor);
  await waits(cursor);
  // (Longer than Kuvo once waited for the answer, after which it sent it again as a turn.)
  await new Promise(done => setTimeout(done, 21000));
  await waits(cursor);
  cursor.go("early");
  await says(cursor, early);
  cursor.go("read");
  await says(cursor, answer);
  cursor.go("ends");
  await ends(cursor, ["> Build it", `Working. ${early}`, "> " + question, answer, "succeeded"]);
  assert.equal(cursor.steers().length, 1);
  assert.equal(cursor.sent().filter(each => each.text.includes(question)).length, 0, "It went again as a turn of its own");
});

// It answers only once the turn has the message, and can't be asked after its process is gone.
test("Grok Build: a message it had as the power went is yours to send again, and the queue goes on", { timeout: 120000 }, async t => {
  const cursor = await scriptedCursor({ signedIn: true });
  t.after(() => cursor.close());
  cursor.seed(id, folder(cursor));
  await cursor.start();
  cursor.script("Build it", { steps: [{ type: "text-delta", text: "Working." }, { until: "ends" }] });
  cursor.script(question, { steps: [{ until: "read" }, { type: "text-delta", text: answer }] });
  cursor.script("Then publish it", { steps: [{ type: "text-delta", text: "Published." }] });
  await cursor.prompt(id, "Build it");
  await says(cursor, "Working.");
  const later = await request(cursor.listener, "POST", `kuvo/sessions/${id}/send`, { id: "msg_later", words: "Then publish it", delivery: "queue" }, headers);
  assert.equal(later.status, 200, later.text);
  await send(cursor);
  await waits(cursor);
  await until(() => cursor.steers().length === 1, "The turn never got it");
  await cursor.powerCut();

  await cursor.start();
  await says(cursor, "Published.");
  let items;
  const item = await until(async () => (items = await queued(cursor)).length === 1 && items[0],
    () => `Not one message waits: ${JSON.stringify(items)}`, 20000);
  assert.equal(item.id, sent);
  assert.match(item.deliveryLine, /not confirmed/);
  assert.equal(cursor.sent().filter(each => each.text.includes(question)).length, 0, "It went again by itself");
  cursor.go("read");
  const again = await request(cursor.listener, "POST", `kuvo/sessions/${id}/queue/${sent}/now`, undefined, headers);
  assert.equal(again.status, 200, again.text);
  await until(() => cursor.sent().filter(each => each.text.includes(question)).length === 1, "It didn't go again");
  await empties(cursor);
  assert.equal(cursor.sent().filter(each => each.text.includes("Then publish it")).length, 1);
});

test("OpenCode: a message stands where its next step takes it up", {
  timeout: 90000, skip: process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.",
}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  const log = path.join(root, "heard.jsonl");
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1" };
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  const standIn = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(standIn)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  write(log + ".hold", "");
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  write(path.join(home, "agents/sessions", id, "session.json"), JSON.stringify({
    id, projectID: "stand", agent: "build", location: { directory: work },
    model: { providerID: "opencode-agent", id: "default" }, time: { created: 1, updated: 1 },
  }));
  const relay = await localRelay();
  const box = startBox({ binary: boxBinary(), home, env, relay });
  try {
    const listener = await box.ready();
    const heard = () => fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line));
    const rows = async () => (await request(listener, "GET", `kuvo/agents/api/session/${id}/message?order=asc`, undefined, headers, 20000)).json?.data ?? [];
    const fixture = { listener, rows, idles: () => until(async () => {
      const all = await rows();
      return all.some(row => row.type === "idle") && all;
    }, () => "Its turn never ended.\n" + box.log(), 30000) };
    await send(fixture, "Build it", "msg_first");
    await says(fixture, "Working.");
    const native = heard().find(row => row.kind === "created").session;
    const { port } = readJSON(path.join(home, "run/agents/opencode/server.json"));
    const does = (what, body) => fetch(`http://127.0.0.1:${port}/api/session/${native}/fixture-${what}`,
      { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    await send(fixture);
    await waits(fixture);
    await does("read", { before: early });
    await until(async () => (await rows()).some(row => row.id === sent), "It never showed as read");
    await does("end", { words: answer });
    await ends(fixture, ["> Build it", "Working." + early, "> " + question, answer, "succeeded"]);
  } finally {
    await box.stop();
    await stopFixtureHolders(home);
    await relay.close();
  }
});

// An agent can send by the route its person's apps use: what it sends is never marked as the
// person's, whatever mark it gives it. The conversation's own routes turn it away.
test("A message is marked as the person's only when one of their apps sent it", { timeout: 120000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  codex.seed(id, folder(codex));
  await codex.start();
  const claims = { kuvo: { person: true, parts: { words: "Mine" } } };
  const post = async (from, route, body) => {
    const answered = await request(codex.listener, "POST", route, body, from, 45000);
    assert.equal(answered.status, 200, answered.text);
  };
  let turns = 0;
  const marked = async message => {
    const row = (await codex.idles(id, ++turns)).find(each => each.id === message);
    assert.ok(row, message);
    return row.metadata.kuvo.person;
  };
  for (const [name, from] of [["app", headers], ["agent", {}]]) {
    await post(from, `kuvo/sessions/${id}/send`, { id: `msg_words${name}`, words: "Mine", delivery: "steer" });
    assert.equal(await marked(`msg_words${name}`), name === "app", `${name}: words`);
    await post(from, `kuvo/sessions/${id}/send`, { id: `msg_whole${name}`, text: "Mine", metadata: claims, delivery: "steer" });
    assert.equal(await marked(`msg_whole${name}`), name === "app", `${name}: a whole message`);
  }
  const own = [["/prompt", { id: "msg_prompt", text: "Mine", metadata: claims }], ["/edit-resend", { messageID: "msg_prompt", id: "msg_edit", text: "Mine again" }]];
  for (const [route, body] of own) {
    const refused = await request(codex.listener, "POST", codex.route(id) + route, { ...body, id: body.id + "_agent" }, {}, 45000);
    assert.equal(refused.status, 403, refused.text);
    await post(headers, codex.route(id) + route, body);
    if (route === "/edit-resend") turns -= 1;
    assert.equal(await marked(body.id), true, route);
  }
});
