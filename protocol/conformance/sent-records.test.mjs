// What a computer keeps of a message once it's answered (`run/draft-receipts`,
// `run/prompt-receipts`): enough to know it when it's sent again, never its words and pictures.
// The box is real, and is really ended at each step of a send; the agent is the scripted
// Antigravity (`acp.mjs`).
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const desktop = { "x-kuvo-from": "app" };
const session = "ses_records";
const base = "kuvo/sessions/" + session;
const folders = ["draft-receipts", "prompt-receipts"];
const picture = Buffer.alloc(400_000, 7).toString("base64");
const message = (id, text) => ({ id, text, message: { files: [{ name: "shot.png", uri: "data:image/png;base64," + picture }] } });
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;

async function computerOn(t, name) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  here.agents.seed(session, { directory: here.home });
  return here;
}
const heard = (here, text) => here.agents.prompts().filter(prompt => prompt.includes(text)).length;
const offer = (record, draft) => request(record, "POST", base + "/draft", draft, desktop);
const recordsIn = (here, folder) => {
  const at = path.join(here.home, "run", folder);
  return fs.existsSync(at) ? fs.readdirSync(at).filter(name => name.endsWith(".json")).map(name => path.join(at, name)) : [];
};
const recordsOf = here => folders.flatMap(folder => recordsIn(here, folder));
/** Whether every record there is kept without what was said and sent. */
const short = (here, text) => recordsOf(here).every(file => {
  const bytes = fs.readFileSync(file, "utf8");
  return bytes.length < 2000 && !bytes.includes(text);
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

test("words given back because the agent needs a sign-in are given back again, and aren't kept", { timeout: 60000 }, async t => {
  const here = await computerOn(t, "given-back");
  here.agents.signOut();
  const record = await here.start().ready();
  const draft = message("msg_back", "Given back to the composer");
  const refused = await offer(record, draft);
  assert.equal(refused.json.answer.restore.text, draft.text, refused.text);
  assert.deepEqual((await offer(record, draft)).json, refused.json);
  assert.ok(short(here, draft.text));
});

/** A computer whose update is on trial, with a message sent meanwhile. */
async function onTrial(t, name) {
  const here = await computerOn(t, name);
  const mark = path.join(here.home, "run", "previous");
  write(mark, "versions/0.8.0-beta.103-000000000000/bin\n");
  const box = here.start();
  const draft = message("msg_trial", "Sent while the update was tried");
  const sent = await offer(await box.ready(), draft);
  assert.equal(sent.status, 200, sent.text);
  await until(() => heard(here, draft.text) > 0, "It never reached the agent.", 20000);
  return { here, mark, box, draft, sent };
}

test("an update that goes back still has what waited, and its agent hears it once", { skip: !previous && "Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN to the released kuvo-box.", timeout: 90000 }, async t => {
  const { here, mark, box } = await onTrial(t, "goes-back-waiting");
  const record = await box.ready();
  await until(async () => (await here.agents.rows(record, session)).some(row => row.type === "idle"), "The first turn never ended.", 20000);
  assert.equal((await request(record, "POST", base + "/stop", {}, desktop)).status, 200);
  const waits = ["msg_first", "msg_second"].map(id => ({ id, words: "Waits as " + id, delivery: "queue" }));
  for (const each of waits) assert.deepEqual((await request(record, "POST", base + "/send", each, desktop)).json, { waits: true });
  const both = waits.map(each => [each.id, each.words]);
  assert.deepEqual(await waiting(record), both);
  await box.stop();
  fs.rmSync(mark);

  const older = await here.start(boxBinary(previous)).ready();
  assert.deepEqual(await waiting(older), both);
  assert.equal((await request(older, "POST", base + "/queue/resume", {}, desktop)).status, 200);
  await until(() => waits.every(each => heard(here, each.words)), "What waited never reached the agent.", 30000);
  await delay(1000);
  assert.deepEqual(waits.map(each => heard(here, each.words)), [1, 1]);
});

test("an update that goes back knows what was sent while it was tried", { skip: !previous && "Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN to the released kuvo-box.", timeout: 90000 }, async t => {
  const { here, mark, box, draft, sent } = await onTrial(t, "goes-back");
  await box.stop();
  fs.rmSync(mark);
  const record = await here.start(boxBinary(previous)).ready();
  const again = await offer(record, draft);
  assert.equal(again.status, 200, again.text);
  assert.deepEqual(again.json, sent.json);
  assert.equal((await offer(record, { ...draft, text: "Other words" })).status, 409);
  assert.deepEqual(await here.agents.users(record, session), [draft.id]);
  assert.equal(heard(here, draft.text), 1);
});

test("an older Kuvo installed by hand later never sends a message twice", { skip: !previous && "Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN to the released kuvo-box.", timeout: 90000 }, async t => {
  const here = await computerOn(t, "older-by-hand");
  const box = here.start();
  const first = await box.ready();
  const draft = message("msg_short", "Sent before the older Kuvo");
  const sent = await offer(first, draft);
  assert.equal(sent.status, 200, sent.text);
  const direct = { id: "msg_direct", words: "Sent without a draft" };
  const taken = await request(first, "POST", base + "/send", direct, desktop);
  assert.equal(taken.status, 200, taken.text);
  await until(() => heard(here, direct.words) > 0, "They never reached the agent.", 20000);
  assert.ok(short(here, draft.text));
  await box.stop();
  const record = await here.start(boxBinary(previous)).ready();
  assert.equal((await offer(record, draft)).status, 409);
  assert.deepEqual((await request(record, "POST", base + "/send", direct, desktop)).json, taken.json);
  assert.deepEqual(await here.agents.users(record, session), [draft.id, direct.id]);
  assert.equal(heard(here, draft.text), 1);
});

test("the records of earlier messages lose their words and pictures by themselves, also after Kuvo ended halfway", { skip: process.platform === "win32", timeout: 180000 }, async t => {
  const { here, mark, box, draft, sent } = await onTrial(t, "earlier-records");
  await box.stop();
  // (As an earlier Kuvo kept them: whole.)
  assert.equal(recordsOf(here).length, 2);
  assert.ok(recordsOf(here).every(file => fs.statSync(file).size > picture.length));
  const earlier = Array.from({ length: 60 }, (_, at) => ({ ...draft, id: "msg_earlier" + at }));
  const file = (folder, id) => path.join(here.home, "run", folder, createHash("sha256").update(JSON.stringify([session, id])).digest("hex") + ".json");
  const [asDraft, asMessage] = folders.map(folder => readJSON(file(folder, draft.id)));
  for (const { id } of earlier) {
    write(file("draft-receipts", id), JSON.stringify({ ...asDraft, draft: { ...asDraft.draft, id }, outcome: { ...asDraft.outcome, message: id } }));
    write(file("prompt-receipts", id), JSON.stringify({ ...asMessage, request: { ...asMessage.request, prompt: { ...asMessage.request.prompt, id } } }));
  }
  // One whose answer never came: it's still needed whole.
  const { answer: _, ...begun } = asMessage;
  write(file("prompt-receipts", "msg_begun"), JSON.stringify({ ...begun, request: { ...begun.request, prompt: { ...begun.request.prompt, id: "msg_begun" } } }));
  const unanswered = fs.readFileSync(file("prompt-receipts", "msg_begun"), "utf8");
  fs.rmSync(mark);

  const cut = here.start(undefined, { KUVO_TEST_SEND_STOP: "shortened" });
  await cut.ready();
  await cut.exited;
  const whole = () => recordsOf(here).filter(each => fs.statSync(each).size > 2000);
  assert.ok(whole().length > 1 && whole().length < recordsOf(here).length, `${whole().length} of ${recordsOf(here).length} are whole`);

  const record = await here.start().ready();
  await until(() => whole().length === 1, () => `${whole().length} are still whole.`, 60000, 100);
  assert.equal(fs.readFileSync(file("prompt-receipts", "msg_begun"), "utf8"), unanswered);
  assert.equal(recordsOf(here).length, 2 * 61 + 1);
  for (const each of [draft, earlier[0], earlier[59]]) {
    const again = await offer(record, each);
    assert.equal(again.status, 200, again.text);
    assert.deepEqual(again.json, { ...sent.json, message: each.id });
    assert.equal((await offer(record, { ...each, text: "Other words" })).status, 409);
  }
  assert.deepEqual(await here.agents.users(record, session), [draft.id]);
  assert.equal(heard(here, draft.text), 1);
});

test("a message sent while an update is on trial loses its words and picture once that's confirmed", { timeout: 90000 }, async t => {
  const here = await computerOn(t, "long-trial");
  const mark = path.join(here.home, "run", "previous");
  write(mark, "versions/0.8.0-beta.103-000000000000/bin\n");
  const record = await here.start().ready();
  // (After Kuvo first looked for records to shorten, ten seconds in.)
  await delay(12000);
  const draft = message("msg_long", "Sent late in the trial");
  const sent = await offer(record, draft);
  assert.equal(sent.status, 200, sent.text);
  assert.ok(recordsOf(here).every(file => fs.statSync(file).size > picture.length), "a record was shortened during the trial");
  fs.rmSync(mark);
  await until(() => short(here, draft.text), "They are still whole.", 30000, 100);
  assert.deepEqual((await offer(record, draft)).json, sent.json);
  assert.equal(heard(here, draft.text), 1);
});

/** A paused conversation with a message waiting in it, sent while an update was on trial: its record is whole. */
async function waitingWhole(t, name) {
  const here = await computerOn(t, name);
  const mark = path.join(here.home, "run", "previous");
  write(mark, "versions/0.8.0-beta.103-000000000000/bin\n");
  const box = here.start();
  const record = await box.ready();
  assert.equal((await request(record, "POST", base + "/stop", {}, desktop)).status, 200);
  const waits = { id: "msg_waits", words: "Waits in the queue", delivery: "queue" };
  assert.deepEqual((await request(record, "POST", base + "/send", waits, desktop)).json, { waits: true });
  await box.stop();
  fs.rmSync(mark);
  return { here, waits };
}
/** (A queue with nothing waiting has no `waiting`.) */
const waiting = async record => {
  const queue = await request(record, "GET", base + "/queue", undefined, desktop);
  assert.equal(queue.status, 200, queue.text);
  return (queue.json.waiting ?? []).map(row => [row.id, row.text]);
};

test("a message taken back while its record is shortened can be sent again under its id", { timeout: 90000 }, async t => {
  const { here, waits } = await waitingWhole(t, "taken-back");
  const held = path.join(here.home, "held");
  const record = await here.start(undefined, { KUVO_TEST_SHORTENING_HELD: held }).ready();
  await until(() => fs.existsSync(held), "Nothing was shortened.", 30000, 20);
  const removing = request(record, "DELETE", base + "/queue/" + waits.id + "?receipt=msg_ticket", undefined, desktop);
  await delay(1000);
  fs.rmSync(held);
  const removed = await removing;
  assert.equal(removed.status, 200, removed.text);
  // (Time for what was held to be written, or its record would come back only after the next send.)
  await delay(1000);
  assert.deepEqual(await waiting(record), []);
  const again = await request(record, "POST", base + "/send", { ...waits, words: "Changed, then sent" }, desktop);
  assert.deepEqual(again.json, { waits: true });
  assert.deepEqual(await waiting(record), [[waits.id, "Changed, then sent"]]);
});

for (const step of ["message-taken", "message-answered"]) {
  test(`a message put back in the queue stays there once after Kuvo ended at "${step}"`, { skip: process.platform === "win32", timeout: 90000 }, async t => {
    const { here, waits } = await waitingWhole(t, "put-back-" + step);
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
