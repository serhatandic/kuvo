// A message sent to a conversation at rest while Kuvo ends as its turn starts: with the message in
// the conversation and not out of its queue yet (`start-shown`), out of it with its agent not even
// started (`start-left`), just before it goes to the agent (`start-handing`), and as the agent
// first answers, with nothing of that kept yet (`start-heard`). The next start brings it to the
// agent once, or, where nobody can say whether the agent has it, keeps it in the queue as not
// confirmed. Never lost, never twice.
// And while the send itself is kept, before and after it's handed on (`message-taken`,
// `message-answered`), where whoever sent it sends it again under its ID.
// The box is real, and is really ended at each step. The agents' own programs are the stand-ins:
// Claude Code, Codex and OpenCode, which can be asked whether they have a message, and Antigravity
// and Grok Build, which can't.
import assert from "node:assert/strict";
import fs from "node:fs";
import { standInCodex } from "./codex.mjs";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { headers, result, scriptedClaude, stopFixtureHolders, transcript } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { scriptedOpenCode } from "./opencode-model.mjs";
import { setWakes } from "./wakes.mjs";

const session = "ses_cutstart";
const promptWords = message => (message.params.prompt ?? message.params.input ?? []).map(part => part.text ?? "").join("\n");

/** Each agent's fixture, and the words of each prompt it was handed, in order. */
const agents = {
  "Claude Code": { asked: true, open: scriptedClaude, words: claude => claude.heard().filter(line => line.type === "user")
    .map(line => [line.message.content].flat().map(part => part.text ?? "").join("\n")) },
  Codex: { asked: true, open: scriptedCodex, words: codex => codex.heard().filter(line => line.message?.method === "turn/start").map(line => promptWords(line.message)) },
  OpenCode: { asked: true, open: scriptedOpenCode, words: opencode => opencode.heard().filter(row => row.kind === "prompt").map(row => row.text),
    skip: process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher." },
  Antigravity: { asked: false, open: scriptedAcp, seed: (acp, id, options) => acp.seed(id, providers.agy, options), words: acp => acp.sent("session/prompt").map(promptWords) },
  "Grok Build": { asked: false, open: scriptedCursor, words: cursor => cursor.sent().map(sent => sent.text) },
};

async function opened(t, { open, seed = (fixture, id, options) => fixture.seed(id, options), words }, project = false) {
  const fixture = await open();
  t.after(() => fixture.close());
  const directory = path.join(fixture.home, "..", "work");
  if (project) {
    write(path.join(directory, "notes.txt"), "Notes");
    execFileSync("git", ["init", "-q", directory]);
  }
  if (fixture.seed) seed(fixture, session, project ? { directory } : undefined);
  const id = () => fixture.id ?? session;
  const ask = (method, route, body) => request(fixture.listener, method, `kuvo/sessions/${id()}/${route}`, body, headers, 45000);
  const here = {
    fixture,
    heard: text => words(fixture).filter(prompt => prompt.includes(text)).length,
    ask,
    send: (message, text) => ask("POST", "send", { id: message, words: text }),
    rows: () => transcript(fixture.listener, `kuvo/agents/api/session/${id()}`),
    async waiting() {
      const queue = await ask("GET", "queue?items=1");
      assert.equal(queue.status, 200, queue.text);
      return queue.json.items ?? [];
    },
    /** Its turn ended as `outcome` says. */
    async answered(message, outcome = "succeeded", limit = 30000) {
      let rows = [];
      return until(async () => {
        rows = await here.rows();
        const at = rows.findLastIndex(row => row.type === "user" && row.id === message);
        return at >= 0 && rows.slice(at).some(row => row.type === "idle" && row.outcome === outcome) && rows;
      }, () => `The message's turn never ended (${outcome}).\n${JSON.stringify(rows.slice(-4))}\n${here.told()}`, limit, limit > 30000 ? 500 : 15);
    },
    told: () => `${JSON.stringify(words(fixture))}\n${fixture.log().slice(-6000)}`,
  };
  return here;
}

const message = "msg_cutstart", words = "Cut off as it started";
const unsure = here => async () => (await here.waiting()).some(item => item.id === message && /not confirmed/.test(item.deliveryLine ?? ""));

// Two very different agent protocols. Kuvo goes away after the first reply, with two
// messages already in the agent's line. Nobody opens the conversation after the restart.
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
for (const [name, working] of [
  ["Antigravity", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working." } } }, "hang"]],
  ["Codex", [["item/completed", { item: { type: "agentMessage", id: "m1", text: "Working." } }], "stop"]],
]) for (const cut of ["restart", "crash", "update", "adoption", "Stop"]) {
  const skip = process.platform === "win32" || (cut === "update" && !previous && "Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN to the released kuvo-box.");
  test(`${name}: messages waiting behind an interrupted turn after ${cut}`, { skip, timeout: 90000 }, async t => {
    const here = await opened(t, agents[name]);
    const { fixture } = here;
    const waits = ["msg_first", "msg_last"];
    // A restarted agent can get earlier words as context. Only the first
    // turn should hang, even if the next prompt quotes the first one.
    fixture.script("Queued msg_", [working[0]]);
    fixture.script(words, cut === "adoption" ? [working[0], { until: "finish" }] : working);
    await fixture.start(cut === "update" ? boxBinary(previous) : undefined);
    assert.equal((await here.send(message, words)).status, 200);
    await until(async () => JSON.stringify(await here.rows()).includes("Working."), here.told, 20000);
    for (const id of waits) {
      const answer = await here.ask("POST", "send", { id, words: "Queued " + id, delivery: "queue" });
      assert.equal(answer.status, 200, answer.text);
    }
    const waiting = () => until(async () => {
      const items = await here.waiting();
      return items.length === waits.length && items.map(item => item.id);
    }, here.told, 10000);
    assert.deepEqual(await waiting(), waits);
    if (cut === "Stop") assert.equal((await here.ask("POST", "stop", {})).status, 200);
    if (cut === "crash" || cut === "adoption") {
      await fixture.crash();
      // A machine crash takes the agent with it. If only the resident
      // crashed, its replacement must let the live turn finish first.
      if (cut === "crash") await stopFixtureHolders(fixture.home);
    } else await fixture.stop();
    await fixture.start();
    if (cut === "adoption") {
      assert.deepEqual(await waiting(), waits);
      assert.equal(here.heard("Queued msg_first"), 0);
      fixture.go("finish");
    }
    if (cut === "Stop") {
      const line = (await here.ask("GET", "queue?items=1")).json;
      assert.equal(line.paused, true, JSON.stringify(line));
      assert.deepEqual(await waiting(), waits);
      assert.equal((await here.ask("POST", "queue/resume", {})).status, 200);
    }
    const prompts = () => agents[name].words(fixture).map(prompt => prompt.split("\n").at(-1));
    await until(() => prompts().includes("Queued msg_last"), here.told, 15000);
    const rows = await here.answered(waits.at(-1));
    assert.equal(rows.find(row => row.type === "idle").outcome, cut === "adoption" ? "succeeded" : "interrupted");
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), [message, ...waits]);
    assert.deepEqual(prompts(), [words, ...waits.map(id => "Queued " + id)]);
    await until(async () => !(await here.waiting()).length, here.told, 10000);
  });
}

// Seed the saved line with the resident stopped. An imported inbox
// must not inherit the importer's clock as its time of arrival.
for (const [name, source, end, queued, recent, selection] of [
  ["25 hours ago", "native", -25, -25, false],
  ["in the bridge home", "bridge", -25, null, false],
  ["with a recent bridge message", "bridge", -25, -1, true],
  ["with a bridge message dated tomorrow", "bridge", -1, 25, false],
  ["during handover", "bridge", -25, null, false, { held: true }],
  ["during preparation", "bridge", -25, null, false, { held: true, startState: "preparing", starts: {} }],
  ["before the agent took it", "bridge", -25, null, false, { held: true, startState: "handing", starts: {} }],
  ["during Send Now", "bridge", -25, null, false, { sendNow: true }],
  ["without a clock", "bridge", null, null, false],
  ["in the distant future", "native", 25, -25, false],
  ["with a recent queued message", "native", -25, -1, true],
  ["with a recent end", "native", -1, -25, true],
  ["with a slightly fast clock", "native", -25, 1, true],
]) test(`Antigravity: age of a line interrupted ${name}`, {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const here = await opened(t, agents.Antigravity);
  const { fixture } = here;
  const at = hours => Date.now() + hours * 3600000;
  const input = { id: "msg_queued", text: "Please continue.\nİzmir", delivery: selection ? "steer" : "queue", files: [], ...selection };
  const inbox = [input];
  if (selection) inbox.push({ id: "msg_after", text: "A follow-up", delivery: "queue", files: [] });
  if (source === "native") {
    await fixture.start();
    await here.waiting();
    await fixture.stop();
    const db = new DatabaseSync(path.join(fixture.home, "run/messages/messages.db"));
    try {
      db.prepare("INSERT INTO message (session,id,state,place,input,at) VALUES (?,?,'waiting',0,?,?)")
        .run(session, input.id, JSON.stringify(input), at(queued));
    } finally { db.close(); }
  } else {
    // beta.49's messageID stores the clock and a counter in the first 12 digits.
    if (queued !== null) {
      const tick = BigInt.asUintN(48, (BigInt(at(queued)) << 12n) + 1n);
      input.id = "msg_" + tick.toString(16).padStart(12, "0") + "ABCDEFGHIJKLMN";
    }
    write(path.join(fixture.home, "agents/sessions", session, "agent.json"), JSON.stringify({ inbox }));
  }
  const time = end === null ? {} : { created: at(end) };
  const messages = [{ type: "user", id: "msg_work", text: "Work", time }];
  if (source === "bridge" && end !== null) {
    messages.push({ type: "idle", id: "msg_done", outcome: "succeeded", time });
  }
  fixture.seed(session, providers.agy, { messages });
  await fixture.start();
  if (!recent) {
    for (let start = 0; start < 2; start++) {
      if (start) { await fixture.stop(); await fixture.start(); }
      const line = await until(async () => {
        const answer = await here.ask("GET", "queue?items=1");
        return answer.json?.items && (answer.json.paused || here.heard(input.text)) && answer.json;
      }, here.told, 10000);
      assert.equal(line.paused, true, JSON.stringify(line));
      assert.equal(line.bar.idle.line, "Queue paused");
      assert.equal(line.bar.idle.go.id, "resume");
      assert.deepEqual(line.items.map(row => [row.id, row.words]), inbox.map(row => [row.id, row.text]));
      for (const item of inbox) assert.equal(here.heard(item.text), 0);
    }
    assert.equal((await here.ask("POST", "queue/resume", {})).status, 200);
  }
  await here.answered(inbox.at(-1).id);
  for (const item of inbox) assert.equal(here.heard(item.text), 1);
  await until(async () => !(await here.waiting()).length, here.told, 10000);
});

test("Codex: messages waiting behind an interrupted turn after the agent heard the first", {
  skip: process.platform === "win32", timeout: 90000,
}, async t => {
  const here = await opened(t, agents.Codex);
  const { fixture } = here;
  // The replacement app-server can answer from the previous one's history.
  write(path.join(fixture.root, "codex-rewind-mode"), "legacy");
  fixture.script("First turn", [{ until: "finish" }]);
  fixture.env.KUVO_TEST_SEND_STOP = "start-heard#2";
  await fixture.start();
  assert.equal((await here.send("msg_before", "First turn")).status, 200);
  await until(() => here.heard("First turn"), here.told, 10000);
  for (const [id, text] of [[message, words], ["msg_last", "After the cut"]]) {
    const answer = await here.ask("POST", "send", { id, words: text, delivery: "queue" });
    assert.equal(answer.status, 200, answer.text);
  }
  await until(async () => (await here.waiting()).length === 2, here.told, 10000);
  fixture.go("finish");
  await until(async () => !(await here.ask("GET", "queue").then(() => true, () => false)), "Kuvo never ended.", 30000);
  await fixture.stop();
  await stopFixtureHolders(fixture.home);
  delete fixture.env.KUVO_TEST_SEND_STOP;
  await fixture.start();
  await until(() => here.heard("After the cut"), here.told, 15000);
  const rows = await here.answered("msg_last");
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_before", message, "msg_last"]);
  assert.deepEqual(agents.Codex.words(fixture).map(prompt => prompt.split("\n").at(-1)), ["First turn", words, "After the cut"]);
  assert.deepEqual(await here.waiting(), []);
});

// The native thread already knows the conversation. The next message can reach it
// directly or, if stopped during startup, alongside the next one. Count the whole prompt either way.
for (const [name, agent] of Object.entries(agents)) for (const action of ["Send Now", "Stop"]) {
  test(`${name}: ${action} while resuming keeps the first message and its file`, { skip: agent.skip, timeout: 90000 }, async t => {
    const here = await opened(t, agent, true), { fixture } = here;
    await fixture.start();
    await here.send("msg_before", "Establish the conversation");
    await here.answered("msg_before");
    await fixture.stop();
    await stopFixtureHolders(fixture.home);
    await fixture.start();

    const first = "Check the sample", second = "Begin with the blue one";
    const sent = await here.ask("POST", "send", { id: "msg_first", words: first,
      files: [{ name: "sample.txt", uri: "data:text/plain;base64,c2FtcGxl" }] });
    assert.equal(sent.status, 200, sent.text);
    if (action === "Stop") {
      const stop = await here.ask("POST", "stop", {});
      assert.equal(stop.status, 200, stop.text);
    }
    const now = await here.ask("POST", "send", { id: "msg_second", words: second, delivery: "now" });
    assert.equal(now.status, 200, now.text);
    const rows = await here.answered("msg_second");
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_before", "msg_first", "msg_second"]);
    const prompts = agent.words(fixture).join("\n");
    for (const text of [first, second]) assert.equal(prompts.split(text).length - 1, 1, here.told());
    assert.ok(prompts.indexOf(first) < prompts.indexOf(second), here.told());
    assert.match(prompts, /attachments[/\\].*[/\\]sample\.txt/, here.told());
    assert.deepEqual(await here.waiting(), []);
  });
}

// Hold the real adapter after history was assembled, or lose that start and hold
// its retry. Stop must win before any native request for the first message.
for (const [name, agent] of Object.entries(agents)) for (const retry of [false, true]) {
  const when = retry ? "on the retry of" : "after preparing";
  test(`${name}: Stop ${when} an unsent prompt keeps it whole`, { skip: agent.skip, timeout: 90000 }, async t => {
    const here = await opened(t, agent), { fixture } = here;
    fixture.env[retry ? "KUVO_TEST_RETRY_HANDOVER" : "KUVO_TEST_PAUSE_HANDOVER"] = "msg_first";
    await fixture.start();
    await here.send("msg_before", "Establish the conversation");
    await here.answered("msg_before");
    const first = "Start of paste\n" + "Ünicode\n".repeat(2400) + "End of paste";
    const sent = await here.ask("POST", "send", { id: "msg_first", words: first, files: [
      { name: "sample.txt", uri: "data:text/plain;base64,c2FtcGxl" },
      { name: "pixel.png", uri: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==" },
    ] });
    assert.equal(sent.status, 200, sent.text);
    await until(() => fixture.log().includes(`Waiting for Stop ${when} msg_first`), here.told, 15000);
    const stop = await here.ask("POST", "stop", {});
    assert.equal(stop.status, 200, stop.text);
    await here.answered("msg_first", "interrupted");
    assert.equal(here.heard("Start of paste"), 0);
    await here.send("msg_second", "Now do the second part");
    await here.answered("msg_second");
    const next = agent.words(fixture).at(-1);
    assert.equal(next.split(first).length, 2, "The whole paste must arrive once");
    assert.ok(next.indexOf(first) < next.indexOf("Now do the second part"));
    assert.ok(next.includes("[You]\n" + first));
    assert.match(next, /Open these attached files with your tools/);
    assert.match(next, /attachments[/\\].*[/\\]pixel\.png/);
    assert.match(next, /attachments[/\\].*[/\\]sample\.txt/);
    assert.doesNotMatch(next, /in this message already/);
    await here.send("msg_third", "One more thing");
    await here.answered("msg_third");
    assert.equal(here.heard("Start of paste"), 1);
  });
}

test("A confirmed start after restart also settles the earlier request it carried", {
  skip: agents.OpenCode.skip, timeout: 90000,
}, async t => {
  const here = await opened(t, agents.OpenCode), { fixture } = here;
  fixture.env.KUVO_TEST_PAUSE_HANDOVER = "msg_first";
  fixture.env.KUVO_TEST_SEND_STOP = "start-heard";
  await fixture.start();
  await here.send("msg_first", "Missed at first");
  await until(() => fixture.log().includes("Waiting for Stop after preparing msg_first"), here.told, 15000);
  assert.equal((await here.ask("POST", "stop", {})).status, 200);
  await here.answered("msg_first", "interrupted");
  await here.send("msg_second", "Carrier").catch(() => undefined);
  await until(async () => !(await here.ask("GET", "queue").then(() => true, () => false)), "Kuvo never ended.", 30000);
  await fixture.stop();
  assert.equal(here.heard("Missed at first"), 1);
  delete fixture.env.KUVO_TEST_SEND_STOP;
  const state = () => JSON.parse(fs.readFileSync(path.join(fixture.home, "agents/sessions", fixture.id, "agent.json"), "utf8"));
  await fixture.start();
  await here.answered("msg_second", "interrupted");
  // Before the first receipt check finishes, the queue can still omit
  // this start. Wait for the resident to settle the actual message.
  const db = new DatabaseSync(path.join(fixture.home, "run/messages/messages.db"), {readOnly: true});
  try {
    const current = db.prepare("SELECT input FROM message WHERE session=? AND id=?");
    const pending = () => current.get(fixture.id, "msg_second")?.input;
    await until(() => !pending(), () => JSON.stringify([pending(), state().threads, fixture.log().slice(-500)]), 9000);
  } finally { db.close(); }
  assert.deepEqual(await here.waiting(), []);
  await here.send("msg_third", "After restart");
  await here.answered("msg_third");
  assert.equal(here.heard("Missed at first"), 1, here.told());
  assert.equal(here.heard("Carrier"), 1, here.told());
  const saved = state();
  assert.ok(!saved.missedPrompts?.includes("msg_first"), JSON.stringify({
    missed: saved.missedPrompts, receipts: saved.promptReceipts, prompts: agents.OpenCode.words(fixture),
    queue: await here.waiting(),
  }));
});

/** The conversation on its next start, after Kuvo ended at `step` of the message's own. */
async function cutOff(t, agent, step, first = false) {
  const here = await opened(t, agent), { fixture } = here;
  await fixture.start();
  if (!first) {
    assert.equal((await here.send("msg_before", "Said before it")).status, 200);
    await here.answered("msg_before");
  }
  await fixture.stop();

  fixture.env.KUVO_TEST_SEND_STOP = step;
  await fixture.start();
  // (It ends before or after the send is answered: either way the message is the box's.)
  await here.send(message, words).catch(() => undefined);
  await until(async () => !(await here.ask("GET", "queue").then(() => true, () => false)), "Kuvo never ended.", 30000);
  await fixture.stop();
  if (step === "start-heard") await until(() => here.heard(words) > 0, () => "The agent never had it.\n" + here.told());
  else if (step !== "message-answered") assert.equal(here.heard(words), 0, here.told());

  delete fixture.env.KUVO_TEST_SEND_STOP;
  await fixture.start();
  return here;
}

const skip = agent => agent.skip || process.platform === "win32";
const steps = ["message-taken", "message-answered", "start-shown", "start-left", "start-handing", "start-heard"];
// (And one that begins its conversation, which its agent doesn't have yet.)
const cuts = [...steps.map(step => [step, false]), ["start-left", true], ["start-handing", true]];
for (const [name, agent] of Object.entries(agents)) for (const [step, first] of cuts) {
  const uncertain = step === "start-handing" && !agent.asked;
  test(`${name}: a ${first ? "first message" : "message"} whose turn Kuvo ended at "${step}" ${uncertain ? "waits as not confirmed, and goes once it's sent again" : "reaches the agent once"}`,
    { skip: skip(agent), timeout: 120000 }, async t => {
      const here = await cutOff(t, agent, step, first);
      if (step.startsWith("message-")) {
        const again = await here.send(message, words);
        assert.equal(again.status, 200, again.text);
      }
      if (uncertain) {
        await until(unsure(here), () => "It isn't said not to be confirmed.\n" + here.told(), 30000);
        // (Looked at again and again meanwhile: never sent by itself.)
        await delay(1500);
        assert.equal(here.heard(words), 0, here.told());
        const again = await here.ask("POST", `queue/${message}/now`, {});
        assert.equal(again.status, 200, again.text);
      }
      // (OpenCode's server can't say which turn it had under way as Kuvo ended without warning: the
      // turn is said to be cut short, as any other.)
      const cut = name === "OpenCode" && step === "start-heard";
      const rows = await here.answered(message, cut ? "interrupted" : "succeeded");
      assert.equal(here.heard(words), 1, here.told());
      assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), [...first ? [] : ["msg_before"], message]);
      await until(async () => !(await here.waiting()).length, () => "It's still in the queue.\n" + here.told());
      // Its sender never had an answer, and asks once more: it's known.
      const known = await here.send(message, words);
      assert.equal(known.status, 200, known.text);
      // A second dispatch could reach the agent after the sender got its receipt.
      await delay(500);
      assert.equal(here.heard(words), 1, here.told());
    });
}

// What's sent after it is told what came before it: not a message that still waits.
for (const [name, agent] of Object.entries(agents)) {
  test(`${name}: a message cut off as it went to the agent is heard once with another sent meanwhile`, { skip: skip(agent), timeout: 120000 }, async t => {
    const here = await cutOff(t, agent, "start-handing");
    const after = "Sent while nobody knew";
    assert.equal((await here.send("msg_after", after)).status, 200);
    await here.answered("msg_after");
    if (!agent.asked) {
      await until(unsure(here), () => "It isn't said not to be confirmed.\n" + here.told(), 30000);
      assert.equal(here.heard(words), 0, here.told());
      assert.equal((await here.ask("POST", `queue/${message}/now`, {})).status, 200);
    }
    await here.answered(message);
    await until(() => here.heard(words), () => "The agent never had it.\n" + here.told(), 30000);
    await until(async () => !(await here.waiting()).length, () => "It's still in the queue.\n" + here.told());
    // Watch both prompts for a late duplicate after the queue empties.
    await delay(1500);
    assert.deepEqual([here.heard(words), here.heard(after)], [1, 1], here.told());
  });
}

for (const [name, agent] of Object.entries(agents).filter(([, agent]) => !agent.asked)) {
  test(`${name}: a message that waits as not confirmed can be taken out`, { skip: skip(agent), timeout: 120000 }, async t => {
    const here = await cutOff(t, agent, "start-handing");
    await until(unsure(here), () => "It isn't said not to be confirmed.\n" + here.told(), 30000);
    const removed = await here.ask("DELETE", `queue/${message}?receipt=msg_ticket`);
    assert.equal(removed.status, 200, removed.text);
    assert.equal(removed.json.removed.words, words);
    await until(async () => !(await here.waiting()).length, () => "It's still in the queue.\n" + here.told());
    assert.equal((await here.send("msg_after", "Sent after it")).status, 200);
    const rows = await here.answered("msg_after");
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_before", "msg_after"]);
    assert.equal(here.heard(words), 0, here.told());
  });
}

// Kuvo's own message has nobody to send it again: it goes again by itself, once where its agent can't say whether it
// has it.
for (const [name, agent] of Object.entries(agents)) for (const step of ["start-handing", "start-heard"]) {
  test(`${name}: a wake-up whose turn Kuvo ended at "${step}" reaches the agent once`, { skip: skip(agent), timeout: 120000 }, async t => {
    const here = await opened(t, agent), { fixture } = here;
    fixture.env.KUVO_TEST_ROUTINE_GATHER_MS = "500";
    await fixture.start();
    assert.equal((await here.send("msg_before", "Said before it")).status, 200);
    await here.answered("msg_before");
    await fixture.stop();
    setWakes(fixture.home, fixture.id ?? session, { wakes: { [Math.floor(Date.now() / 1000) - 1 + "-Once01"]: words } });
    fixture.env.KUVO_TEST_SEND_STOP = step;
    await fixture.start();
    await until(async () => !(await here.ask("GET", "queue").then(() => true, () => false)), () => "Kuvo never ended.\n" + here.told(), 30000);
    await fixture.stop();
    delete fixture.env.KUVO_TEST_SEND_STOP;
    await fixture.start();
    await until(() => here.heard(words) > 0, () => "The agent never had it.\n" + here.told(), 30000);
    await until(async () => !(await here.waiting()).length, () => "It's still in the queue.\n" + here.told());
    // A recovered wake must stay at one delivery even after the queue empties.
    await delay(2000);
    assert.equal(here.heard(words), 1, here.told());
  });
}

async function crashed(here, beforeRestart) {
  await until(async () => !(await here.ask("GET", "queue").then(() => true, () => false)), here.told, 15000);
  await here.fixture.stop();
  await stopFixtureHolders(here.fixture.home);
  beforeRestart?.();
  delete here.fixture.env.KUVO_TEST_SEND_STOP;
  delete here.fixture.env.KUVO_TEST_PAUSE_HANDOVER;
  delete here.fixture.env.KUVO_TEST_PAUSE_SNAPSHOT;
  await here.fixture.start();
}

for (const [name, agent] of Object.entries(agents)) {
  for (const [pause, log] of [
    ["SNAPSHOT", "Waiting for Stop during snapshot"],
    ["HANDOVER", "Waiting for Stop after preparing"],
  ]) test(`${name}: crash during Stop at ${pause} keeps the complete unsent request`, {skip: skip(agent), timeout: 90000}, async t => {
    const here = await opened(t, agent), { fixture } = here;
    fixture.env[`KUVO_TEST_PAUSE_${pause}`] = message;
    fixture.env.KUVO_TEST_SEND_STOP = "start-stopped";
    await fixture.start();
    const paste = "Start " + "1234567890".repeat(2400) + " end";
    await here.send(message, paste);
    await until(() => fixture.log().includes(log), here.told, 15000);
    await here.ask("POST", "stop", {}).catch(() => undefined);
    await crashed(here);
    await here.send("msg_after", "After power loss");
    await here.answered("msg_after");
    assert.equal(here.heard(paste), 1);
    assert.deepEqual(await here.waiting(), []);
  });

  test(`${name}: a missed inline attachment without a generated path still reaches the agent`, {skip: skip(agent), timeout: 60000}, async t => {
    const here = await opened(t, agent), { fixture } = here;
    fixture.env.KUVO_TEST_PAUSE_HANDOVER = message;
    await fixture.start();
    const answer = await here.ask("POST", "send", { id: message, words, files: [{name: "pasted.txt", uri: "data:text/plain,hello%20there"}] });
    assert.equal(answer.status, 200, answer.text);
    await until(() => fixture.log().includes("Waiting for Stop after preparing"), here.told, 15000);
    await here.ask("POST", "stop", {});
    await here.answered(message, "interrupted");
    await here.send("msg_after", "Read the paste");
    await here.answered("msg_after");
    const prompts = agent.words(fixture);
    const paths = prompts.flatMap(text => [...text.matchAll(/^Attached file: (.+)$/gm)].map(match => match[1]));
    const readable = paths.filter(file => file.startsWith(fixture.home + path.sep)
      && fs.existsSync(file) && fs.readFileSync(file, "utf8") === "hello there");
    assert.equal(here.heard("hello there") + readable.length, 1, here.told());
  });
}

test("Antigravity confirms the carried message even if its only answer is the final result", {skip: skip(agents.Antigravity), timeout: 90000}, async t => {
  const here = await opened(t, agents.Antigravity), { fixture } = here;
  fixture.env.KUVO_TEST_PAUSE_HANDOVER = message;
  fixture.env.KUVO_TEST_SEND_STOP = "start-settled";
  fixture.script("No intermediate output", [{end: "end_turn"}]);
  await fixture.start();
  await here.send(message, words);
  await until(() => fixture.log().includes("Waiting for Stop after preparing"), here.told, 15000);
  await here.ask("POST", "stop", {});
  await here.answered(message, "interrupted");
  await here.send("msg_carrier", "No intermediate output").catch(() => undefined);
  await crashed(here);
  await here.send("msg_after", "After the final result");
  await here.answered("msg_after");
  assert.equal(here.heard(words), 1, here.told());
});

test("After a switch on retry, the new agent's native receipt settles the interrupted start", {skip: skip(agents.Codex), timeout: 90000}, async t => {
  const here = await opened(t, agents["Claude Code"]), { fixture } = here;
  const root = fixture.env.HOME;
  standInCodex(root);
  write(path.join(root, "codex-rewind-mode"), "full");
  Object.assign(fixture.env, {
    CODEX_HOME: path.join(root, ".codex"), KUVO_CODEX_ROOT: root,
    KUVO_TEST_LOSE_INITIAL_START: message, KUVO_TEST_RETRY_MS: "4000", KUVO_TEST_SEND_STOP: "start-heard",
  });
  await fixture.start();
  await here.send(message, words);
  await until(async () => (await here.rows()).some(row => row.metadata?.kuvo?.nativeAttempt), here.told, 15000);
  const answer = await request(fixture.listener, "POST", `kuvo/agents/api/session/${session}/model`, {model: {providerID: "codex-cli", id: "gpt-test"}}, headers, 45000);
  assert.equal(answer.status, 200, answer.text);
  delete fixture.env.KUVO_TEST_LOSE_INITIAL_START;
  await crashed(here, () => {
    // Verify who will actually be asked. The new agent might itself
    // recognise a duplicate even when Kuvo first asked the wrong one.
    const db = new DatabaseSync(path.join(fixture.home, "run/messages/messages.db"), {readOnly: true});
    try {
      const {starts} = JSON.parse(db.prepare("SELECT input FROM message WHERE session=? AND id=?").get(session, message).input);
      assert.equal(starts.agent, "codex-cli");
      assert.ok(starts.thread);
      assert.equal(starts.handed.length, 1);
    } finally { db.close(); }
  });
  const sends = () => fs.readFileSync(path.join(root, "codex-heard.jsonl"), "utf8").trim().split("\n")
    .map(line => JSON.parse(line)).filter(row => row.message?.method === "turn/start");
  await until(async () => !(await here.waiting()).length, here.told, 15000);
  await here.send("msg_after", "New task");
  await here.answered("msg_after");
  assert.equal(sends().filter(row => promptWords(row.message).includes(words)).length, 1);
});

// Opening the file and writing the PID are separate operations. A zero
// from the empty file would test the entire process group for liveness.
function startingPid(gate, why) {
  return until(() => {
    const file = gate + ".pid";
    if (!fs.existsSync(file)) return;
    const pid = Number(fs.readFileSync(file, "utf8"));
    if (Number.isSafeInteger(pid) && pid > 1) return pid;
  }, why, 20000);
}

// The stand-ins gate the last pre-send discovery request for Claude and Grok,
// app-server and ACP initialization, and both OpenCode server launches.
async function waitingForStart(t, name, agent, work, idle) {
  const here = await opened(t, agent);
  const { fixture } = here;
  if (idle) fixture.env.KUVO_TEST_STANDS_STILL_MS = String(idle);
  const gate = name === "OpenCode" ? path.join(fixture.home, "..", "heard.jsonl.slow-start")
    : path.join(fixture.control ?? fixture.env.HOME, "slow-start");
  await fixture.start();
  write(gate, String(work));
  const sent = await here.send(message, words);
  assert.equal(sent.status, 200, sent.text);
  return { here, gate, pid: await startingPid(gate, here.told) };
}

// Longer than each program was given, and many idle intervals. Run the waits together.
test("An agent working through a slow start still takes its message once", { concurrency: true, timeout: 195000 }, async t => {
  await Promise.all(Object.entries(agents).map(([name, agent]) => t.test(name, { skip: agent.skip }, async t => {
    const { here } = await waitingForStart(t, name, agent, name === "Antigravity" ? 123000 : 33000, 8000);
    await here.answered(message, "succeeded", 165000);
    assert.equal(here.heard(words), 1, here.told());
  })));
});

for (const [name, agent] of Object.entries(agents)) for (const stop of [false, true]) {
  test(`${name}: ${stop ? "Stop" : "retry"} while waiting for the first message to start`, { skip: agent.skip, timeout: 70000 }, async t => {
    const { here, gate, pid } = await waitingForStart(t, name, agent, 0, stop ? undefined : 3000);
    const { fixture } = here;
    const open = await here.ask("GET", "open?limit=50");
    assert.equal(open.json.running, true, open.text);
    assert.ok(open.json.workingTitle && open.json.turn, open.text);
    if (stop) assert.equal((await here.ask("POST", "stop", {})).status, 200);
    const rows = await here.answered(message, stop ? "interrupted" : "failed");
    assert.equal(here.heard(words), 0);
    await until(() => {
      try { process.kill(pid, 0); return false; } catch (error) { return error.code === "ESRCH"; }
    }, "The unresponsive process survived.", 5000);
    if (stop) return;
    assert.equal(rows.find(row => row.type === "idle").error.message, `${name} didn't start. Try again.`);
    if (name === "Claude Code") await until(() => fixture.log().includes("timed out waiting for mcp_set_servers"), here.told, 5000);
    fs.unlinkSync(gate);
    const retry = await request(fixture.listener, "POST", `kuvo/agents/api/session/${fixture.id ?? session}/edit-resend`,
      { messageID: message, id: "msg_retry", text: words }, headers, 45000);
    assert.equal(retry.status, 200, retry.text);
    await here.answered("msg_retry");
    assert.equal(here.heard(words), 1, here.told());
  });
}

test("Claude Code is offered Kuvo's tools again after a per-server failure", { timeout: 60000 }, async t => {
  const here = await opened(t, agents["Claude Code"]);
  const { fixture } = here;
  await fixture.start();
  const down = path.join(fixture.env.HOME, "tools-down");
  write(down, "1");
  const offered = () => fixture.heard().filter(frame => frame.request?.subtype === "mcp_set_servers");
  for (const id of [message, "msg_next", "msg_again"]) {
    assert.equal((await here.send(id, id)).status, 200);
    await here.answered(id);
    if (id === message) fs.unlinkSync(down);
    assert.equal(here.heard(id), 1);
  }
  assert.equal(offered().length, 2);
  assert.equal(offered()[0].pid, offered()[1].pid);
});

test("OpenCode: a slow compatibility reply after the server opens still allows the first turn", {
  skip: agents.OpenCode.skip, timeout: 60000,
}, async t => {
  const here = await opened(t, agents.OpenCode);
  const { fixture } = here;
  const gate = path.join(fixture.home, "..", "heard.jsonl.slow-provider");
  await fixture.start();
  write(gate, "12000");
  assert.equal((await here.send(message, words)).status, 200);
  await until(() => fs.existsSync(gate + ".pid"), here.told, 15000);
  await here.answered(message);
  assert.equal(here.heard(words), 1, here.told());
});

test("Claude Code keeps the last turn's background command when Stop cancels the next start", { timeout: 60000 }, async t => {
  const here = await opened(t, agents["Claude Code"]);
  const { fixture } = here;
  const down = path.join(fixture.env.HOME, "tools-down"), gate = path.join(fixture.env.HOME, "slow-start");
  const task = { task_id: "t_build", task_type: "local_bash", description: "Build" };
  fixture.script(words, [
    { type: "system", subtype: "task_started", ...task, tool_use_id: "tool_build", is_backgrounded: true, session_id: "$SESSION" },
    { type: "system", subtype: "background_tasks_changed", tasks: [task], session_id: "$SESSION" },
    result(["$UUID"]),
  ]);
  await fixture.start();
  write(down, "1");
  await here.send(message, words);
  await here.answered(message);
  await until(async () => (await fixture.work()).sessions[session]?.commands === 1, here.told);
  fs.unlinkSync(down);
  write(gate, "0");
  await here.send("msg_cancel", "Cancel this");
  await until(() => fs.existsSync(gate + ".pid"), here.told);
  await here.ask("POST", "stop", {});
  await here.answered("msg_cancel", "interrupted");
  assert.equal(here.heard("Cancel this"), 0);
  assert.equal((await fixture.work()).sessions[session]?.commands, 1);
  fs.unlinkSync(gate);
  await here.send("msg_continue", "Keep going");
  await here.answered("msg_continue");
  const users = fixture.heard().filter(frame => frame.type === "user");
  assert.deepEqual(users.map(frame => frame.pid), [users[0].pid, users[0].pid]);
});

test("OpenCode: a slow first check of its version and commands still allows the first turn", {
  skip: agents.OpenCode.skip, timeout: 80000,
}, async t => {
  const here = await opened(t, agents.OpenCode);
  const { fixture } = here;
  const gate = path.join(fixture.home, "..", "heard.jsonl");
  await fixture.start();
  write(gate + ".slow-version", "16500");
  write(gate + ".slow-help", "6500");
  assert.equal((await here.send(message, words)).status, 200);
  await here.answered(message, "succeeded", 60000);
  assert.ok(fs.existsSync(gate + ".slow-version.pid") && fs.existsSync(gate + ".slow-help.pid"));
  assert.equal(here.heard(words), 1, here.told());
});

// Simulate a cold disk on the first boot and on the next one. Retain the
// conversation and sign-in across the restart, but no agent or holder.
for (const stuck of [false, true]) test(stuck
  ? "A silent program fails cleanly on first start and after wake"
  : "A cold program answers once on first start and after wake",
{ concurrency: true, timeout: 280000 }, async t => {
  await Promise.all(Object.entries(agents).map(([name, agent]) => t.test(name, { skip: agent.skip }, async t => {
    const here = await opened(t, agent);
    const { fixture } = here;
    const gate = name === "OpenCode" ? path.join(fixture.home, "..", "heard.jsonl.cold-start")
      : path.join(fixture.control ?? fixture.env.HOME, "cold-start");
    if (stuck) fixture.env.KUVO_TEST_STANDS_STILL_MS = "4000";
    for (const [id, ms] of [["msg_first", 90000], ["msg_awake", 60000]]) {
      if (id === "msg_awake") {
        await fixture.stop();
        await stopFixtureHolders(fixture.home);
        await fixture.restartServer?.();
        fs.rmSync(gate + ".pid");
        fs.rmSync(gate + ".ready", { force: true });
      }
      write(gate, String(stuck ? 0 : ms));
      await fixture.start();
      const sent = await here.send(id, id);
      assert.equal(sent.status, 200, sent.text);
      const pid = await startingPid(gate, here.told);
      const open = await here.ask("GET", "open?limit=50");
      assert.ok(open.json.running && open.json.workingTitle && open.json.turn, open.text);
      const rows = await here.answered(id, stuck ? "failed" : "succeeded", stuck ? 30000 : ms + 40000);
      assert.equal(rows.filter(row => row.type === "user" && row.id === id).length, 1);
      assert.equal(here.heard(id), stuck ? 0 : 1, here.told());
      if (stuck) {
        assert.equal(rows.findLast(row => row.type === "idle").error.message, `${name} didn't start. Try again.`);
        await until(() => {
          try { process.kill(pid, 0); return false; } catch (error) { return error.code === "ESRCH"; }
        }, "The silent program survived.", 5000);
      } else {
        const ready = JSON.parse(fs.readFileSync(gate + ".ready", "utf8"));
        assert.equal(ready.pid, pid, "The cold program changed before it was ready.");
        assert.ok(ready.elapsed >= ms, "The turn skipped the cold program.");
      }
    }
  })));
});
