// What waits in a stopped conversation goes in the order it came once it's let go: nothing sent later
// passes it, and one nobody can say reached its agent doesn't keep the rest waiting.
// The box is real. The agent is the scripted Antigravity (`acp.mjs`), which can't be asked whether it has a message.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { transcript } from "./claude.mjs";

const desktop = { "x-kuvo-from": "app" };
const session = "ses_inOrder", lead = "ses_lead";
const chunk = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });

/** `inbox`: what its agent's line had as Kuvo last ended. */
async function open(t, name, { inbox, scripts = {} } = {}) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  here.agents.seed(lead, { directory: here.home });
  here.agents.seed(session, { directory: here.home, metadata: { kuvo: { startedBy: lead } } });
  for (const [words, steps] of Object.entries(scripts)) here.agents.script(words, steps);
  if (inbox) write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({ inbox }));
  const record = await here.start().ready();
  const ask = async (method, route, body) => {
    const answer = await request(record, method, `kuvo/sessions/${session}/${route}`, body, desktop, 45000);
    assert.equal(answer.status, 200, `${route}: ${answer.text}`);
    return answer.json;
  };
  return {
    here,
    stop: () => ask("POST", "stop", {}),
    resume: () => ask("POST", "queue/resume", {}),
    send: (words, delivery = "queue") => ask("POST", "send", { id: "msg_" + words.replace(/\W/g, ""), words, delivery }),
    async tool(name, args) {
      const answer = await request(record, "POST", "kuvo/agent-tools", { name, arguments: args, session: lead }, desktop, 45000);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.isError, false, answer.text);
      return answer.json.text;
    },
    items: async () => (await ask("GET", "queue?items=1")).items ?? [],
    rows: () => transcript(record, `kuvo/agents/api/session/${session}`),
    /** What the agent was given, message by message. */
    heard: () => here.agents.inputs().flatMap(text => text.match(/Work on this|First|Second|Third|Fourth|Unsure/g) ?? []),
    async hears(...wanted) {
      await until(() => this.heard().length >= wanted.length, async () => `It heard ${JSON.stringify(this.heard())}, and these wait: ${JSON.stringify(await this.items())}`, 20000);
      // Keep listening for repeats after the last expected message.
      await delay(1000);
      assert.deepEqual(this.heard(), wanted);
    },
  };
}

test("a message sent right after Resume goes behind those that waited", { timeout: 60000 }, async t => {
  const box = await open(t, "after-resume");
  await box.stop();
  for (const words of ["First", "Second", "Third"]) await box.send(words);
  await box.resume();
  await box.send("Fourth");
  await box.hears("First", "Second", "Third", "Fourth");
});

test("what's sent while the first of those that waited is worked on goes behind the rest", { timeout: 60000 }, async t => {
  const box = await open(t, "while-first", { scripts: { First: [chunk("Working."), { until: "done" }] } });
  await box.stop();
  for (const words of ["First", "Second"]) await box.send(words);
  await box.resume();
  await until(() => box.heard().length === 1, "The first never went.");
  await box.send("Third");
  await box.send("Fourth");
  box.here.agents.go("done");
  await box.hears("First", "Second", "Third", "Fourth");
});

test("a message its agent may have doesn't keep the others waiting after Resume", { timeout: 60000 }, async t => {
  const box = await open(t, "unsure-first", { inbox: [{ id: "msg_unsure", text: "Unsure", delivery: "steer", startState: "handing" }] });
  await until(async () => (await box.items()).some(item => item.id === "msg_unsure"), "It isn't listed.");
  await box.stop();
  for (const words of ["First", "Second"]) await box.send(words);
  await box.resume();
  await box.hears("First", "Second");
  assert.deepEqual((await box.items()).map(item => [item.id, /not confirmed/.test(item.deliveryLine)]), [["msg_unsure", true]]);
});

test("a hung turn is stopped, and what its lead sent since goes in order once it ends", { timeout: 120000 }, async t => {
  const box = await open(t, "hung", { scripts: { "Work on this": [chunk("Working."), { until: "let-go" }] } });
  await box.send("Work on this");
  await until(() => box.heard().length === 1, "Its turn never began.");
  await box.tool("stop_session", { session });
  for (const text of ["First", "Second", "Third"]) await box.tool("send_message", { to: session, text });
  await box.tool("resume_session", { session });
  await box.tool("send_message", { to: session, text: "Fourth" });
  // A new message must leave the stopped turn and its queue alone.
  await delay(3000);
  assert.deepEqual(box.heard(), ["Work on this"], "None goes while the turn it stopped goes on.");
  box.here.agents.go("let-go");
  await box.hears("Work on this", "First", "Second", "Third", "Fourth");
});

const maybeLost = /^Stopped .+ The message it was just given may not have arrived\. If read_conversation shows no answer to it, send it again\.$/;
const uncertain = /not confirmed\. Send Now to retry/;

test("a message a hung turn was being given stays with the person who sent it", { timeout: 120000 }, async t => {
  const box = await open(t, "given-person", { scripts: { "Work on this": [{ until: "never" }] } });
  await box.send("Work on this", "now");
  await until(() => box.heard().length === 1, "Its turn never began.");
  await box.stop();
  await until(async () => uncertain.test((await box.items())[0]?.deliveryLine), "It's never said that it may not have arrived.", 60000);
  const [item, ...more] = await box.items();
  assert.deepEqual([item.words, item.shownIn, item.actions.idle.menu.map(action => action.id), more], ["Work on this", "composer", ["now", "edit", "remove"], []]);
  assert.deepEqual(box.heard(), ["Work on this"], "It doesn't go again by itself.");
});

for (const stops of ["person", "lead"]) {
  test(`what a lead sent, being given as the ${stops} stops the turn, doesn't go again, and what waits behind it does`, { timeout: 120000 }, async t => {
    const box = await open(t, "lead-given-" + stops, { scripts: { "Work on this": [chunk("Working."), { until: "done" }], First: [{ until: "never" }] } });
    await box.send("Work on this");
    await until(() => box.heard().length === 1, "Its turn never began.");
    for (const text of ["First", "Second"]) await box.tool("send_message", { to: session, text });
    box.here.agents.go("done");
    await until(() => box.heard().includes("First"), "The first never went.");
    if (stops === "person") {
      await box.stop();
      await box.resume();
    } else {
      assert.match(await box.tool("stop_session", { session }), maybeLost);
      // Resume must still see an unfinished turn after Stop has had time to take effect.
      await delay(1000);
      // Told while the stopped turn hasn't ended: only the second goes by itself.
      const told = await box.tool("resume_session", { session });
      assert.match(told, /its turn hasn't ended yet: the message that waits there goes once it does\. One sent earlier isn't confirmed/);
    }
    await until(() => box.heard().includes("Second"), "The second never went.", 60000);
    await until(async () => uncertain.test((await box.items())[0]?.deliveryLine), "It's never said that the first may not have arrived.", 60000);
    assert.equal((await box.items()).length, 1);
    assert.deepEqual(box.heard(), ["Work on this", "First", "Second"]);
  });
}

for (const begun of [false, true]) {
  test(`a lead whose message began the turn it stops ${begun ? "isn't told it may be lost once its agent answers" : "hears that it may not have arrived"}`, { timeout: 60000 }, async t => {
    const box = await open(t, "lead-began-" + begun, { scripts: { "Work on this": [...begun ? [chunk("Working.")] : [], { until: "never" }] } });
    await box.tool("send_message", { to: session, text: "Work on this" });
    await until(async () => begun ? JSON.stringify(await box.rows()).includes("Working.") : box.heard().length === 1, "Its turn never began.");
    const told = await box.tool("stop_session", { session });
    assert.equal(maybeLost.test(told), !begun, told);
    assert.deepEqual(box.heard(), ["Work on this"]);
  });
}
