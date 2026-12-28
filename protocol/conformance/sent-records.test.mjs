// What a computer keeps of a message once it's answered: enough to know it when it's sent again,
// never its words and pictures.
// The box is real, and is really ended at each step of a send; the agent is the scripted
// Antigravity (`acp.mjs`).
import assert from "node:assert/strict";
import { test } from "node:test";
import { request, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { receipts } from "./line.mjs";

const desktop = { "x-kuvo-from": "app" };
const session = "ses_records";
const base = "kuvo/sessions/" + session;
const picture = Buffer.alloc(400_000, 7).toString("base64");
const message = (id, text) => ({ id, text, message: { files: [{ name: "shot.png", uri: "data:image/png;base64," + picture }] } });

async function computerOn(t, name, model) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  here.agents.seed(session, { directory: here.home, model });
  return here;
}
const heard = (here, text) => here.agents.prompts().filter(prompt => prompt.includes(text)).length;
const offer = (record, draft) => request(record, "POST", base + "/draft", draft, desktop);
const recordsOf = here => ["draft", "send"].flatMap(kind => receipts(here.home, kind));
/** Whether every record there is kept without what was said and sent. */
const short = (here, text) => recordsOf(here).every(row => {
  const kept = JSON.stringify(row);
  return kept.length < 2000 && !kept.includes(text);
});

const steps = ["draft-begun", "message-begun", "message-taken", "message-answered", "draft-answered"];
for (const step of steps) {
  test(`a message offered again after Kuvo ended at "${step}" is in its conversation once`, { skip: process.platform === "win32", timeout: 90000 }, async t => {
    const here = await computerOn(t, "offered-" + step);
    const draft = message("msg_offered", "Offered until it's answered");
    const first = here.start(undefined, { KUVO_TEST_SEND_STOP: step });
    const lost = offer(await first.ready(), draft).catch(() => null);
    await first.exited;
    assert.equal((await lost)?.status, undefined, "it was answered before Kuvo ended");

    const record = await here.start().ready();
    const answer = await offer(record, draft);
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.message, draft.id);
    assert.deepEqual(answer.json.answer, { send: { text: draft.text, quoted: true } });
    assert.deepEqual((await offer(record, draft)).json, answer.json);
    assert.equal((await offer(record, { ...draft, text: "Other words" })).status, 409);
    assert.equal((await offer(record, { ...draft, message: {} })).status, 409);
    await until(() => heard(here, draft.text) > 0, "It never reached the agent.", 20000);
    assert.equal(heard(here, draft.text), 1);
    assert.deepEqual(await here.agents.users(record, session), [draft.id]);
    assert.equal(recordsOf(here).length, 2);
    assert.ok(short(here, draft.text), "its words or picture are kept in its records");
  });

  test(`a message Kuvo took goes once by itself after it ended at "${step}"`, { skip: process.platform === "win32", timeout: 90000 }, async t => {
    const here = await computerOn(t, "taken-" + step);
    const draft = message("msg_taken", "Taken before Kuvo ended");
    const first = here.start(undefined, { KUVO_TEST_SEND_STOP: step });
    const saved = await request(await first.ready(), "POST", base + "/delivery?computer=here", draft, desktop);
    assert.equal(saved.status, 202, saved.text);
    await first.exited;

    const record = await here.start().ready();
    await until(async () => (await request(record, "GET", "kuvo/data/messages/" + saved.json.operation, undefined, desktop)).json?.status === "committed",
      "It was never said delivered.", 30000, 100);
    await until(() => heard(here, draft.text) > 0, "It never reached the agent.", 20000);
    assert.equal(heard(here, draft.text), 1);
    assert.deepEqual(await here.agents.users(record, session), [draft.id]);
    assert.ok(short(here, draft.text), "its words or picture are kept in its records");
  });
}

test("words given back for a model that's gone are given back again after choosing another, and aren't kept", { timeout: 60000 }, async t => {
  const here = await computerOn(t, "given-back", "acp-retired");
  const record = await here.start().ready();
  const draft = message("msg_back", "Given back to the composer");
  const model = async () => (await request(record, "GET", "kuvo/sessions/models?sessions=" + session)).json.sessions[session];
  await until(async () => (await model())?.missing === "gone", "The model was never listed as gone.");
  const refused = await offer(record, draft);
  assert.equal(refused.status, 200, refused.text);
  assert.deepEqual(refused.json.answer.restore, { text: draft.text }, refused.text);
  assert.equal(refused.json.answer.action.do, "choose");

  // A fresh decision would send it now. The same draft must get its original reply.
  const changed = await request(record, "POST", `kuvo/agents/api/session/${session}/model`,
    { model: { providerID: "antigravity", id: "acp-test" } }, desktop);
  assert.equal(changed.status, 200, changed.text);
  await until(async () => (await model())?.runs, "The selected model never became available.");
  assert.deepEqual((await offer(record, draft)).json, refused.json);
  assert.deepEqual(here.agents.prompts(), []);
  assert.equal(recordsOf(here).length, 1);
  assert.ok(short(here, draft.text));
});

/** A paused conversation with a message waiting in it. */
async function waitsHere(t, name) {
  const here = await computerOn(t, name);
  const box = here.start();
  const record = await box.ready();
  assert.equal((await request(record, "POST", base + "/stop", {}, desktop)).status, 200);
  const waits = { id: "msg_waits", words: "Waits in the queue", delivery: "queue" };
  assert.deepEqual((await request(record, "POST", base + "/send", waits, desktop)).json, { waits: true });
  await box.stop();
  return { here, waits };
}
/** (A queue with nothing waiting has no `waiting`.) */
const waiting = async record => {
  const queue = await request(record, "GET", base + "/queue", undefined, desktop);
  assert.equal(queue.status, 200, queue.text);
  return (queue.json.waiting ?? []).map(row => [row.id, row.text]);
};

test("a message taken back can be sent again under its id", { timeout: 90000 }, async t => {
  const { here, waits } = await waitsHere(t, "taken-back");
  const record = await here.start().ready();
  const removed = await request(record, "DELETE", base + "/queue/" + waits.id + "?receipt=msg_ticket", undefined, desktop);
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual(await waiting(record), []);
  const again = await request(record, "POST", base + "/send", { ...waits, words: "Changed, then sent" }, desktop);
  assert.deepEqual(again.json, { waits: true });
  assert.deepEqual(await waiting(record), [[waits.id, "Changed, then sent"]]);
});

for (const step of ["message-taken", "message-answered"]) {
  test(`a message put back in the queue stays there once after Kuvo ended at "${step}"`, { skip: process.platform === "win32", timeout: 90000 }, async t => {
    const { here, waits } = await waitsHere(t, "put-back-" + step);
    const box = here.start();
    let record = await box.ready();
    const remove = base + "/queue/" + waits.id + "?receipt=msg_ticket";
    const removed = await request(record, "DELETE", remove, undefined, desktop);
    assert.equal(removed.status, 200, removed.text);
    await box.stop();
    const back = { ...removed.json.removed, kept: true };
    const cut = here.start(undefined, { KUVO_TEST_SEND_STOP: step });
    const lost = request(await cut.ready(), "POST", base + "/queue/add", back, desktop).catch(() => null);
    await cut.exited;
    assert.equal((await lost)?.status, undefined, "it was answered before Kuvo ended");

    record = await here.start().ready();
    for (let times = 0; times < 2; times++) {
      const undone = await request(record, "POST", base + "/queue/add", back, desktop);
      assert.equal(undone.status, 200, undone.text);
      assert.equal(undone.json.waits, true);
      assert.deepEqual(await waiting(record), [[waits.id, waits.words]]);
    }
    assert.equal((await request(record, "DELETE", remove, undefined, desktop)).status, 404, "the earlier removal took it out again");
    assert.deepEqual(here.agents.prompts(), []);
  });
}
