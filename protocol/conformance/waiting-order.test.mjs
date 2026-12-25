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

test("a hung turn is stopped, and what its lead sent since goes in order once it's resumed", { timeout: 120000 }, async t => {
  const box = await open(t, "hung", { scripts: { "Work on this": [chunk("Working."), { until: "let-go" }] } });
  await box.send("Work on this");
  await until(() => box.heard().length === 1, "Its turn never began.");
  t.diagnostic(await box.tool("stop_session", { session }));
  for (const text of ["First", "Second", "Third"]) t.diagnostic(await box.tool("send_message", { to: session, text }));
  t.diagnostic(JSON.stringify((await box.items()).map(item => [item.words, item.on, item.delivery, item.held])));
  t.diagnostic(await box.tool("resume_session", { session }));
  t.diagnostic(await box.tool("send_message", { to: session, text: "Fourth" }));
  await delay(3000);
  t.diagnostic(JSON.stringify([box.heard(), (await box.items()).map(item => [item.words, item.on, item.delivery, item.held])]));
  box.here.agents.go("let-go");
  await box.hears("Work on this", "First", "Second", "Third", "Fourth");
});

for (const sender of ["person", "lead"]) {
  test(`a message a hung turn was being given, sent by the ${sender}`, { timeout: 120000 }, async t => {
    const box = await open(t, "given-" + sender, { scripts: { "Work on this": [{ until: "let-go" }] } });
    if (sender === "person") await box.send("Work on this", "now");
    else t.diagnostic(await box.tool("send_message", { to: session, text: "Work on this" }));
    await until(() => box.heard().length === 1, "Its turn never began.");
    t.diagnostic("before: " + JSON.stringify(await box.items()));
    t.diagnostic(await box.tool("stop_session", { session }));
    for (const wait of [500, 5000, 25000]) {
      await delay(wait);
      t.diagnostic(`after ${wait}: ` + JSON.stringify((await box.items()).map(item => [item.words, item.deliveryLine, item.shownIn, item.held, item.actions?.idle])));
    }
    t.diagnostic("rows: " + JSON.stringify((await box.rows()).map(row => [row.type, row.text ?? row.outcome ?? row.error, row.metadata?.kuvo?.person])));
    t.diagnostic("lead heard: " + JSON.stringify(box.here.agents.inputs().filter(text => !text.includes("Work on this")).map(text => text.slice(-600))));
    t.diagnostic("read: " + (await box.tool("read_conversation", { of: session })).slice(0, 900));
    t.diagnostic(await box.tool("resume_session", { session }));
    t.diagnostic("log: " + box.here.log?.().slice(-1500));
  });
}
