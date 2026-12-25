// A message sent to a conversation at rest while Kuvo ends as its turn starts: with the message in
// the conversation and not out of its queue yet (`start-shown`), out of it with its agent not even
// started (`start-left`), just before it goes to the agent (`start-handing`), and as the agent
// first answers, with nothing of that kept yet (`start-heard`). The next start brings it to the agent once, or, where nobody can
// say whether the agent has it, keeps it in the queue as not confirmed. Never lost, never twice.
// And while the send itself is kept, before and after it's handed on (`message-taken`,
// `message-answered`), where whoever sent it sends it again under its ID.
// The box is real, and is really ended at each step. The agents' own programs are the stand-ins:
// Claude Code, Codex and OpenCode, which can be asked whether they have a message, and Antigravity
// and Grok Build, which can't.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { headers, scriptedClaude, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { opencodePid, openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

const session = "ses_cutstart";
const promptWords = message => (message.params.prompt ?? message.params.input ?? []).map(part => part.text ?? "").join("\n");

/** One resident on the scripted OpenCode server. */
async function scriptedOpenCode() {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  const log = path.join(root, "heard.jsonl");
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1" };
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  const relay = await localRelay();
  let resident, listener;
  const opencode = {
    home, env, id: undefined,
    get listener() { return listener; },
    async start() {
      resident = startBox({ binary: boxBinary(), home, env, relay });
      listener = await resident.ready();
      if (!opencode.id) {
        const made = await request(listener, "POST", "kuvo/sessions", { folder: work, model: { providerID: "opencode-agent", id: "default" }, approval: "askFirst" }, headers, 45000);
        assert.equal(made.status, 200, made.text);
        opencode.id = made.json.info?.id ?? made.json.id;
      }
      return listener;
    },
    async stop() {
      await resident?.stop();
      resident = undefined;
      // The next box takes the running server up only where its process runs the program it was
      // started from: this one runs the script's runtime, so that program is that runtime.
      const record = path.join(home, "run/agents/opencode/server.json");
      const program = fs.existsSync(record) && readJSON(record).nativeExecutable;
      if (program) {
        fs.rmSync(program);
        fs.symlinkSync(fs.realpathSync(process.execPath), program);
      }
    },
    async close() {
      const pid = opencodePid(home);
      await opencode.stop();
      if (pid) await stopPids([pid]);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
    log: () => resident?.log() ?? "",
    heard: () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [],
  };
  return opencode;
}

/** Each agent's fixture, and the words of each prompt it was handed, in order. */
const agents = {
  "Claude Code": { asked: true, open: scriptedClaude, words: claude => claude.heard().filter(line => line.type === "user")
    .map(line => [line.message.content].flat().map(part => part.text ?? "").join("\n")) },
  Codex: { asked: true, open: scriptedCodex, words: codex => codex.heard().filter(line => line.message?.method === "turn/start").map(line => promptWords(line.message)) },
  OpenCode: { asked: true, open: scriptedOpenCode, words: opencode => opencode.heard().filter(row => row.kind === "prompt").map(row => row.text),
    skip: process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher." },
  Antigravity: { asked: false, open: scriptedAcp, seed: (acp, id) => acp.seed(id, providers.agy), words: acp => acp.sent("session/prompt").map(promptWords) },
  "Grok Build": { asked: false, open: scriptedCursor, words: cursor => cursor.sent().map(sent => sent.text) },
};

async function opened(t, { open, seed = (fixture, id) => fixture.seed(id), words }) {
  const fixture = await open();
  t.after(() => fixture.close());
  if (fixture.seed) seed(fixture, session);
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
    async answered(message, outcome = "succeeded") {
      let rows = [];
      return until(async () => {
        rows = await here.rows();
        const at = rows.findLastIndex(row => row.type === "user" && row.id === message);
        return at >= 0 && rows.slice(at).some(row => row.type === "idle" && row.outcome === outcome) && rows;
      }, () => `The message's turn never ended (${outcome}).\n${JSON.stringify(rows.slice(-4))}\n${here.told()}`, 30000);
    },
    told: () => `${JSON.stringify(words(fixture))}\n${fixture.log().slice(-6000)}`,
  };
  return here;
}

const message = "msg_cutstart", words = "Cut off as it started";
const unsure = here => async () => (await here.waiting()).some(item => item.id === message && /not confirmed/.test(item.deliveryLine ?? ""));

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
