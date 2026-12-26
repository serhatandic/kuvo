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
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { request, until } from "./adapter.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { headers, scriptedClaude, transcript } from "./claude.mjs";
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
    await delay(2000);
    assert.equal(here.heard(words), 1, here.told());
  });
}
