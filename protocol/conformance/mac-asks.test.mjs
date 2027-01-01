// Like withAgentFixture this needs agent-runtime-fixture, for a screen and permission
// observations in the test home only. Real residents, scripted coding agents.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { openLine, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { Tools } from "./agent-tools.mjs";
import { headers, transcript } from "./claude.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const fixture = process.env.KUVO_CONFORMANCE_AGENT_FIXTURE === "1";
const options = { skip: !fixture, timeout: 180000 };
const full = { permissions: [], metadata: { kuvo: { applied: "fullAccess" } } };
const why = "Check the warning in the narrow window.";
const session = "ses_report";
const other = "ses_compare";
const route = id => "kuvo/sessions/" + id + "/asks";
const facts = (box, values = {}) => write(path.join(box.home, "test-mac.json"),
  JSON.stringify({ at: "you", screenRecording: false, accessibility: true, fullDiskAccess: false, ...values }));
const cards = async (ask, id = session) => {
  const reply = await ask("GET", route(id), undefined, headers);
  assert.equal(reply.status, 200, reply.text);
  return reply.json.asks;
};
const call = async (ask, id = session, permission = "screen", reason = why) => {
  const response = await ask("POST", "kuvo/agent-tools", { session: id, name: "mac_ask", arguments: { permission, why: reason } });
  assert.equal(response.status, 200, response.text);
  return response.json;
};
const answer = (ask, card, answer, from = headers) => ask("POST", route(card.session) + "/" + card.id, { answer }, from);
const receipt = async (listener, id) => (await transcript(listener, "kuvo/agents/api/session/" + id))
  .filter(row => row.metadata?.kuvo?.proposal?.kind === "macPermission");

test("one switch wakes both Antigravity and Codex across a Helper and resident restart", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box);
  const root = box.env.HOME;
  box.env.PATH = standInCodex(root) + path.delimiter + box.env.PATH;
  box.env.CODEX_HOME = path.join(root, ".codex");
  box.env.KUVO_CODEX_ROOT = root;
  box.agents.seed(session, { directory: box.home, ...full });
  seedCodexSession(box.home, other, { directory: box.home, ...full });
  const first = box.start();
  const ask = box.connect(await first.ready());
  assert.match((await call(ask, session, "accessibility")).text, /already allowed/i);
  assert.deepEqual(await cards(ask), []);
  await box.agents.holdTurn(session, { name: "mac_ask", args: { permission: "screen", why } });
  assert.match((await call(ask)).text, /on a card in this conversation/);
  await box.agents.finishTurn(session);
  const [card] = await cards(ask);
  assert.match(card.shown.title, /^Allow Screen Recording on Studio\?$/);
  assert.ok(card.shown.line.includes(why));
  assert.deepEqual(card.choices.map(c => c.title), ["Open System Settings", "Not Now"]);
  assert.equal(card.keys?.return, "once");
  assert.equal((await answer(ask, card, "always")).status, 400);
  assert.equal((await answer(ask, card, "once", {})).status, 403);
  assert.match((await call(ask, other)).text, /already waiting/i);
  assert.deepEqual(await cards(ask, other), []);
  facts(box, { fail: true });
  assert.equal((await answer(ask, card, "once")).status, 502);
  assert.equal((await cards(ask))[0].id, card.id, "Open can be retried after a failure");
  facts(box);
  assert.equal((await answer(ask, card, "once")).status, 200);
  assert.match((await cards(ask))[0].message, /Quit & Reopen/);
  facts(box, { screenRecording: null });
  await until(async () => (await cards(ask))[0]?.shown.note.includes("confirm access"), "Missing facts shouldn't resolve the request.");
  await first.stop();
  const listener = await box.start().ready();
  const resumed = box.connect(listener);
  assert.equal((await cards(resumed)).length, 1);
  facts(box, { screenRecording: true });
  await until(() => box.agents.prompts().some(text => text.includes("Screen Recording is allowed")), "Antigravity didn't resume.", 30000);
  const codex = path.join(root, "codex-heard.jsonl");
  await until(() => fs.existsSync(codex) && fs.readFileSync(codex, "utf8").includes("Screen Recording is allowed"), "Codex didn't resume.", 30000);
  for (const id of [session, other]) {
    assert.deepEqual(await cards(resumed, id), []);
    const records = await receipt(listener, id);
    assert.equal(records.length, 1);
    assert.equal(records[0].metadata.kuvo.proposal.words, "Allowed");
  }
  facts(box);
  assert.match((await call(resumed)).text, /on a card/);
});

test("Not Now answers every waiter and suppresses repeated asks across conversations", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box, { at: "nobody" });
  for (const id of [session, other, "ses_third"]) box.agents.seed(id, { directory: box.home, ...full });
  const listener = await box.start().ready();
  const ask = box.connect(listener);
  assert.equal((await call(ask, session, "files", " ")).isError, true);
  assert.equal((await call(ask, session, "camera")).isError, true);
  await Promise.all([session, other].map(id => call(ask, id, "files")));
  const all = [...await cards(ask), ...await cards(ask, other)];
  assert.equal(all.length, 1);
  const [card] = all;
  assert.match(card.title, /Full Disk Access/);
  assert.match(card.shown.note, /Nobody/);
  assert.match(card.shown.note, /both agents/);
  assert.deepEqual(card.choices.map(c => c.title), ["Not Now"]);
  assert.ok(!card.keys?.return, "Return must never answer Not Now for everyone");
  assert.equal((await answer(ask, card, "reject")).status, 200);
  await until(() => box.agents.prompts().filter(text => text.includes("Not Now")).length === 2, "Both agents should continue without access.", 30000);
  for (const id of [session, other, "ses_third"]) {
    assert.match((await call(ask, id, "files")).text, /Not Now/);
    assert.deepEqual(await cards(ask, id), []);
  }
  facts(box, { fullDiskAccess: true });
  assert.match((await call(ask, other, "files")).text, /already allowed/i);
});

test("a stopped owner hands the switch to the next conversation, even after its turn ended", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box, { machine: true });
  for (const id of [session, other]) box.agents.seed(id, { directory: box.home, ...full });
  const listener = await box.start().ready();
  const ask = box.connect(listener);
  assert.match((await call(ask)).text, /doesn’t apply/);
  facts(box, { screenRecording: null });
  assert.match((await call(ask)).text, /couldn’t confirm/);
  assert.deepEqual(await cards(ask), []);
  facts(box);
  await call(ask);
  const [card] = await cards(ask);
  await call(ask);
  await call(ask, other);
  const stop = await ask("POST", "kuvo/sessions/" + session + "/stop", {}, headers);
  assert.equal(stop.status, 200, stop.text);
  assert.deepEqual(await cards(ask), []);
  const [next] = await cards(ask, other);
  assert.notEqual(card.id, next.id);
  assert.equal((await answer(ask, card, "reject")).status, 404);
  facts(box, { screenRecording: true });
  await until(() => box.agents.prompts().some(text => text.includes("Screen Recording is allowed")), "The second agent didn't resume.", 30000);
  assert.deepEqual(await receipt(listener, session), []);
  assert.equal((await receipt(listener, other)).length, 1);
});

test("archiving the owner hands its card to the next conversation", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box);
  for (const id of [session, other]) box.agents.seed(id, { directory: box.home, ...full });
  const ask = box.connect(await box.start().ready());
  await call(ask);
  await call(ask, other);
  const [first] = await cards(ask);
  const archive = archived => ask("POST", "kuvo/sessions/" + session + "/archive", { archived }, headers);
  assert.equal((await archive(true)).status, 200);
  const [next] = await cards(ask, other);
  assert.equal(next?.session, other);
  assert.equal((await archive(false)).status, 200);
  assert.deepEqual(await cards(ask), []);
  assert.equal((await answer(ask, first, "reject")).status, 404);
  assert.equal((await cards(ask, other))[0].id, next.id);
});

test("a paused conversation keeps its answer until Resume", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box);
  box.agents.seed(session, { directory: box.home, ...full });
  const ask = box.connect(await box.start().ready());
  const base = "kuvo/sessions/" + session;
  await box.agents.holdTurn(session);
  await call(ask);
  const [card] = await cards(ask);
  const queued = await ask("POST", base + "/send", { id: "msg_later", words: "Later.", delivery: "queue" }, headers);
  assert.equal(queued.status, 200, queued.text);
  assert.equal((await ask("POST", base + "/queue/hold", {}, headers)).json.paused, true);
  await box.agents.finishTurn(session);
  assert.equal((await answer(ask, card, "reject")).status, 200);
  const answers = () => box.agents.prompts().filter(text => text.includes("Not Now"));
  await until(async () => {
    const queue = (await ask("GET", base + "/queue", undefined, headers)).json;
    return queue.paused && queue.waiting?.some(row => row.text.includes("Not Now"));
  }, "The answer never reached the paused queue.");
  assert.equal(answers().length, 0);
  assert.equal((await ask("POST", base + "/queue/resume", {}, headers)).json.paused, false);
  await until(() => answers().length === 1, "The paused agent missed the answer after Resume.", 20000);
});

test("Send Now from the composer or queue keeps the same card until a real Stop", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box);
  box.agents.seed(session, { directory: box.home, ...full });
  const listener = await box.start().ready();
  const ask = box.connect(listener);
  const base = "kuvo/sessions/" + session;
  const send = async (id, words, delivery) => {
    const result = await ask("POST", base + "/send", { id, words, delivery }, headers);
    assert.equal(result.status, 200, result.text);
  };
  for (const prompt of ["Check the warning", "Try the other window", "Also check the title"]) {
    box.agents.script(prompt, [
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working" } } },
      "hang",
    ]);
  }
  const running = text => until(async () => {
    // The first prompt also has instructions. Wait for the turn's work, so it
    // really is under way when the next message interrupts it.
    const rows = await box.agents.rows(listener, session);
    const first = rows.findIndex(row => row.type === "user" && row.text?.includes(text));
    return first >= 0 && rows.slice(first + 1).some(row => row.type === "assistant"
      && row.content?.some(part => part.type === "text" && part.text === "Working"));
  }, () => "Never started " + text + ": " + JSON.stringify(box.agents.prompts().map(p => p.slice(-100))), 20000);
  await send("msg_first", "Check the warning", "steer");
  await running("Check the warning");
  await call(ask);
  const [card] = await cards(ask);
  const draft = { id: "msg_next", text: "Try the other window", message: { delivery: "now" } };
  const sent = await ask("POST", base + "/delivery?computer=here", draft, headers);
  assert.ok([200, 202].includes(sent.status), sent.text);
  await running("Try the other window");
  assert.equal((await cards(ask))[0]?.id, card.id);
  await send("msg_last", "Also check the title", "queue");
  const now = await ask("POST", base + "/queue/msg_last/now", {}, headers);
  assert.equal(now.status, 200, now.text);
  await running("Also check the title");
  const ends = async () => (await box.agents.rows(listener, session)).filter(row => row.type === "idle");
  assert.deepEqual((await ends()).map(row => row.reason), ["superseded", "superseded"]);
  assert.equal((await cards(ask))[0]?.id, card.id);
  const late = await ask("POST", base + "/stop", { turn: "msg_first" }, headers);
  assert.equal(late.status, 200, late.text);
  assert.equal((await cards(ask))[0]?.id, card.id, "a late Stop belongs to the old turn");
  const stop = await ask("POST", base + "/stop", {}, headers);
  assert.equal(stop.status, 200, stop.text);
  await until(async () => (await ends()).length === 3, "The last turn didn't stop.", 20000);
  const last = (await ends())[2];
  assert.equal(last.outcome, "interrupted");
  assert.notEqual(last.reason, "superseded");
  assert.deepEqual(await cards(ask), []);
});

test("a desktop on another computer can open and answer with the released ask protocol", {
  ...options, skip: !fixture || !hasWire(),
}, async t => {
  const lab = await bench(t, { agents: true });
  const first = await lab.computer("Laptop");
  const primary = first.connect(await first.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => lab.leases.leaseFor(setup.setup), "Laptop never became main.", 30000);
  const studio = await lab.computer("Studio");
  assert.equal((await studio.join(invite.json.code)).code, 0);
  facts(studio);
  // The cost is independent of the log, including long earlier tool output.
  const messages = Array.from({ length: 3000 }, (_, i) => i % 2
    ? { type: "assistant", finish: "stop", content: [{ type: "text", text: "Earlier answer " + i + ".".repeat(500) }] }
    : { type: "user", text: "Earlier request " + i });
  studio.agents.seed(session, { directory: studio.home, messages, ...full });
  const local = studio.connect(await studio.start().ready());
  const frames = [];
  // Count the encrypted request and response, including the two 17-byte relay envelopes.
  const measured = { device() {
    const link = lab.relay.device();
    return { ...link,
      send(to, payload) { frames.push(1 + to.length + payload.length); link.send(to, payload); },
      async next(ms) { const bytes = await link.next(ms); frames.push(bytes.length); return bytes; },
    };
  }};
  const app = await relayDesktop(t, measured, studio, local, Buffer.alloc(32, 73), 457, "Laptop desktop", { pairOn: primary });
  const far = app.ask;
  frames.length = 0;
  assert.deepEqual(await cards(far), []);
  const idle = frames.splice(0);
  assert.equal(idle.length, 4);
  await call(local);
  const [card] = await cards(far);
  assert.match(card.shown.note, /Studio’s screen/);
  assert.equal(card.kind, "permission");
  // Read only the fields an older client knows. No new answer or feature negotiation.
  const once = card.choices.find(c => c.answer === "once");
  assert.equal(once.title, "Open System Settings");
  assert.equal((await answer(far, card, once.answer)).status, 200);
  assert.match((await cards(far))[0].message, /Quit & Reopen/);
  assert.equal((await answer(far, card, "reject")).status, 200);
  assert.deepEqual(await cards(far), []);
  // The released link uses four frames per exchange (request, response head, body, end).
  assert.deepEqual(frames.slice(-4), idle, "No extra data before or after a request");
  assert.equal(frames.length, 20, JSON.stringify(frames));
  assert.ok(frames.reduce((n, size) => n + size, 0) <= 4150, JSON.stringify(frames));
  console.log("macOS ask, open, waiting, decline, empty, in bytes", JSON.stringify(frames));
  assert.deepEqual(await cards(local), []);
  await until(() => studio.agents.prompts().some(text => text.includes("Not Now")), "The remote answer didn't reach the agent.", 30000);
});

test("Full Access still asks on a real MCP call and resumes on a manual change", options, async t => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  facts(acp);
  acp.seed(session, providers.agy, { directory: acp.home, ...full });
  await acp.start();
  const args = { name: "mac_ask", arguments: { permission: "screen", why } };
  acp.script("test the layout", [
    { update: { sessionUpdate: "tool_call", toolCallId: "mac1", status: "in_progress",
      name: "mcp_kuvo_call_tool", kind: "other", title: "Run mcp_kuvo_call_tool", rawInput: args } },
    { mcp: { name: "call_tool", arguments: args } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "mac1", status: "completed",
      content: [{ type: "content", content: { type: "text", text: "(said)" } }] } },
  ]);
  await acp.prompt(session, "test the layout");
  await acp.idles(session);
  const asked = acp.heard().find(line => line.mcp)?.mcp;
  assert.equal(asked?.isError, false, JSON.stringify(asked));
  assert.match(asked.text, /on a card/);
  const server = acp.sent("session/new").at(-1).params.mcpServers.find(s => s.name === "kuvo");
  const tools = new Tools(server, acp.env);
  t.after(() => tools.close());
  assert.ok(!(await tools.open()).includes("mac_ask"));
  assert.match(tools.instructions, /macOS denial or blank screenshot\? mac_ask/);
  facts(acp, { screenRecording: true });
  await until(() => acp.sent("session/prompt").length === 2, "The recorded grant never restarted the agent.", 30000);
  assert.equal((await receipt(acp.listener, session)).length, 1);
});

test("an overnight bot needs one answer in the bell until someone decides", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box, { at: "nobody", accessibility: false });
  const folder = path.join(box.home, "bots", "bot_scout");
  const directory = path.join(folder, "workspace");
  fs.mkdirSync(directory, { recursive: true });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_scout", name: "Scout", created: "2026-12-01T08:00:00Z" }));
  for (const [file, value] of [["directory", directory], ["session", session], ["MEMORY.md", ""]]) write(path.join(folder, file), value);
  box.agents.seed(session, { directory, title: "Scout", ...full });
  const listener = await box.start().ready();
  const ask = box.connect(listener);
  const count = async () => (await ask("GET", "kuvo/waiting", undefined, headers)).json.bots;
  const reason = "Click the alert in the sample app.";
  await box.agents.holdTurn(session, { name: "mac_ask", args: { permission: "accessibility", why: reason } });
  await call(ask, session, "accessibility", reason);
  assert.equal(await count(), 0);
  await box.agents.finishTurn(session);
  const [card] = await cards(ask);
  const inBell = async () => {
    const line = await openLine(listener, "", "kuvo/setup/notices/events", headers, 20000);
    try {
      const frame = (await line.frames().next()).value;
      const notice = frame.notices.find(entry => entry.notice.data?.request === card.id);
      return notice && frame.bell.find(row => row.id === notice.id);
    } finally {
      line.close();
    }
  };
  await until(async () => await count() === 1, "The bot never counted as waiting.", 20000);
  await until(inBell, "The permission never reached the bell.", 20000);
  assert.equal((await answer(ask, card, "reject")).status, 200);
  await until(async () => await count() === 0 && !(await inBell()), "The answered card stayed in the bell.", 20000);
});

test("my_asks takes back just its own Mac permission and the next waiter keeps the switch", options, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  facts(box);
  for (const id of [session, other]) box.agents.seed(id, { directory: box.home, ...full });
  const listener = await box.start().ready();
  const ask = box.connect(listener);
  for (const id of [session, other]) assert.equal((await call(ask, id)).isError, false);
  const [first] = await cards(ask);
  const own = async (id, args) => {
    await box.agents.holdTurn(id, { name: "my_asks", args });
    const response = await ask("POST", "kuvo/agent-tools", { session: id, name: "my_asks", arguments: args });
    await box.agents.finishTurn(id);
    return response.json;
  };
  const next = (await own(other, {})).text.split(/\s/)[0];
  assert.ok(next.startsWith("mac_") && next !== first.id);
  const take = { id: first.id, why: "The screenshot arrived." };
  assert.equal((await own(other, take)).isError, true);
  assert.equal((await own(session, take)).isError, false);
  assert.equal((await answer(ask, first, "once")).status, 404);
  assert.deepEqual(await cards(ask), []);
  assert.equal((await cards(ask, other))[0].id, next);
  assert.deepEqual(await receipt(listener, session), []);
});
