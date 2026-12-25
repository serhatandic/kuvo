// A waiting message while Kuvo ends partway through something done with it: handed on as its paused
// queue goes on, saved with other words, or taken back. Asked again after the next start, it's done
// once, and the agent hears the message once, in the last words it was saved with, or never once
// it's taken back. For one that waits in a paused queue and one that waits behind a turn at work.
// The box is real, and is really ended at each step; the agent is the scripted Antigravity (`acp.mjs`).
// What happens as its agent takes it differs per agent, and is in `agents-cut-starts.test.mjs`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { request, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const desktop = { "x-kuvo-from": "app" };
const session = "ses_queuecuts";
const base = "kuvo/sessions/" + session;
const waits = { id: "msg_waits", words: "Waits for its turn", delivery: "queue" };
const work = "Work on this first";
const options = { skip: process.platform === "win32", timeout: 90000 };
const places = ["in a paused queue", "behind a turn at work"];

/** A box that ends at `step`, with the message waiting at `place`. */
async function waiting(t, place, step) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("queue-cuts");
  here.agents.seed(session, { directory: here.home });
  const box = here.start(undefined, { KUVO_TEST_SEND_STOP: step });
  const record = await box.ready();
  const ask = (at, method, route, body) => request(at, method, `${base}/${route}`, body, desktop, 45000);
  const ok = async (...given) => {
    const answer = await ask(...given);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const paused = place === places[0];
  if (paused) {
    await ok(record, "POST", "stop", {});
  } else {
    here.agents.script(work, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working." } } }, { until: "worked" }]);
    await ok(record, "POST", "send", { id: "msg_work", words: work });
    await until(async () => JSON.stringify(await here.agents.rows(record, session)).includes("Working."), "The first turn never began.", 20000);
  }
  const sent = await ok(record, "POST", "send", waits);
  assert.equal(sent.waits ?? false, paused, JSON.stringify(sent));
  const items = async at => ((await ok(at, "GET", "queue?items=1")).items ?? []).map(item => item.id);
  await until(async () => (await items(record)).includes(waits.id), "It never waited.", 10000);
  return {
    here, ask, ok, items, record,
    /** Asks for `route`, which ends the box, and starts the next one. */
    async cut(method, route, body) {
      const lost = ask(record, method, route, body).catch(() => null);
      await box.exited;
      assert.equal((await lost)?.status, undefined, "it was answered before Kuvo ended");
      return here.start().ready();
    },
    /** What the message waits behind is over. */
    goesOn: at => paused ? ok(at, "POST", "queue/resume", {}) : here.agents.go("worked"),
    heard: text => here.agents.inputs().filter(prompt => prompt.includes(text)).length,
    /** Its conversation is at rest, with nothing left in its queue. */
    async atRest(at, turns) {
      await until(async () => (await here.agents.rows(at, session)).filter(row => row.type === "idle").length >= turns && !(await items(at)).length,
        () => `It never came to rest: ${JSON.stringify(here.agents.inputs())}`, 30000);
    },
    before: paused ? 0 : 1,
  };
}

for (const step of ["queue-marked", "queue-in-line"]) {
  test(`a message is handed on once as its paused queue goes on, after Kuvo ended at "${step}"`, options, async t => {
    const queue = await waiting(t, places[0], step);
    const next = await queue.cut("POST", "queue/resume", {});
    await queue.ok(next, "POST", "queue/resume", {});
    await queue.atRest(next, 1);
    assert.equal(queue.heard(waits.words), 1);
    assert.deepEqual(await queue.here.agents.users(next, session), [waits.id]);
  });
}

for (const [place, steps] of [[places[0], ["edit-payload", "edit-saved"]], [places[1], ["edit-in-line"]]]) for (const step of steps) {
  test(`a message ${place} is heard once in its new words, after Kuvo ended at "${step}"`, options, async t => {
    const queue = await waiting(t, place, step);
    const opened = await queue.ok(queue.record, "GET", `queue/${waits.id}/edit`);
    const save = { words: "Said differently", revision: opened.revision };
    const next = await queue.cut("POST", `queue/${waits.id}/edit`, save);
    // (Saved before Kuvo ended, or not: said so, never both.)
    const again = await queue.ask(next, "POST", `queue/${waits.id}/edit`, save);
    if (step === "edit-payload") assert.equal(again.status, 200, again.text);
    else assert.deepEqual([again.status, again.json.revision], [409, opened.revision + 1], again.text);
    await queue.goesOn(next);
    await queue.atRest(next, queue.before + 1);
    assert.equal(queue.heard(save.words), 1);
    assert.equal(queue.heard(waits.words), 0);
  });
}

for (const place of places) for (const step of ["removal-saved", "removal-taken"]) {
  test(`a message ${place} is taken back for good, after Kuvo ended at "${step}"`, options, async t => {
    const queue = await waiting(t, place, step);
    const remove = `queue/${waits.id}?receipt=msg_ticket`;
    const next = await queue.cut("DELETE", remove);
    const removed = await queue.ok(next, "DELETE", remove);
    assert.equal(removed.removed.words, waits.words);
    assert.deepEqual(await queue.items(next), []);
    // What's sent after it goes, and it doesn't.
    await queue.goesOn(next);
    await queue.ok(next, "POST", "send", { id: "msg_after", words: "Sent after it" });
    await queue.atRest(next, queue.before + 1);
    assert.equal(queue.heard("Sent after it"), 1);
    assert.equal(queue.heard(waits.words), 0);
  });
}
