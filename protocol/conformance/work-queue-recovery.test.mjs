// Recover the queue and retain decisions after their events have left the history.
import assert from "node:assert/strict";
import { readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, queueOpening, queueReady, until } from "./adapter.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { forgetSteps, savedRows, saveItems } from "./queue-store.mjs";

const beta = process.env.KUVO_QUEUE_104;
test("a restore on beta 104 survives fifty unrelated edits and an older deleted copy", {
  timeout: 150000, skip: !beta && "Supply the beta 104 executable in KUVO_QUEUE_104.",
}, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio"), lab = await computer("Lab");
  for (const [i, machine] of [studio, lab].entries()) {
    seedPeerSetup(machine.home, relay.url, i + 1, 2);
  }
  const path = machine => machine.home + "/run/work-queue";
  const read = (machine, place) => savedRows(path(machine), place)[0]?.json;
  const stamp = { at: Date.now() - 60000, by: { user: true } };
  const old = {
    id: "wqi_00000000000000000001", owner: "usr_you", title: "Sow", number: 1, order: 1, status: "todo",
    created: { ...stamp, at: stamp.at - 1000 }, updated: stamp, removed: stamp,
    events: [{ ...stamp, kind: "deleted" }], notes: [], sessions: [],
  };
  saveItems(path(studio), old.owner, [old], "own", 1);
  const main = studio.start(boxBinary(beta)), member = lab.start();
  const ask = studio.connect(await main.ready());
  await member.ready();
  const logs = () => main.log().slice(-700) + member.log().slice(-700);
  await until(() => read(lab, "copy")?.removed, logs, 30000);
  const app = { "x-kuvo-from": "app" }, route = "kuvo/work-queue/items/1";
  const restored = await ask("POST", route + "/restore", {}, app);
  assert.equal(restored.status, 200, restored.text);
  for (let n = 0; n < 50; n++) {
    const edit = await ask("PATCH", route, { priority: n % 2 ? "low" : "high" }, app);
    assert.equal(edit.status, 200, edit.text);
  }
  await until(() => read(lab, "copy")?.priority === "low" && read(lab, "copy").updated.at === read(studio).updated.at, logs, 30000);
  await Promise.all([main.stop(), member.stop()]);
  const live = read(lab, "copy");
  assert.equal(live.events.length, 50);
  assert.ok(!live.events.some(event => event.kind === "restored"));
  assert.ok(!live.removed && !live.revisions);
  forgetSteps(path(studio));
  saveItems(path(studio), old.owner, [old]);
  const again = studio.start();
  await again.ready();
  const peer = lab.start();
  await peer.ready();
  await until(() => read(studio)?.priority === "low", () => again.log().slice(-800) + peer.log().slice(-800), 45000);
  assert.ok(!read(studio).removed, "the old deletion buried the restored item");
  await until(() => !read(lab, "copy")?.removed && read(lab, "copy")?.revisions?.removed, "the restore never reached the member", 30000);
});

const queueRoot = computer => path.join(computer.home, "run", "work-queue");
for (const previous of new Set([undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN])) {
  const member = previous ? path.basename(previous) : "a current computer";
  test(`the copy on ${member} keeps the person's handoff when the main retires its history line`, { timeout: 120000 }, async t => {
    const { computer, relay } = await bench(t);
    const studio = await computer("Studio"), lab = await computer("Lab");
    seedPeerSetup(studio.home, relay.url, 1, 2);
    seedPeerSetup(lab.home, relay.url, 2, 2);
    const stamp = { at: 1, by: { user: true } };
    const events = Array.from({ length: 50 }, (_, n) => ({
      at: n + 1, by: stamp.by, kind: "edited", fields: [n ? "title" : "assignee"],
    }));
    saveItems(queueRoot(studio), "usr_you", [{
      id: "wqi_00000000000000000001", owner: "usr_you", title: "Sow", number: 1, order: 1, status: "todo",
      created: stamp, updated: { ...stamp, at: 50 }, events, notes: [], sessions: [],
    }]);
    const main = studio.start(), receiver = lab.start(boxBinary(previous));
    const ask = studio.connect(await main.ready());
    await receiver.ready();
    const copy = () => savedRows(queueRoot(lab), "copy")[0]?.json;
    const logs = () => main.log().slice(-700) + receiver.log().slice(-700);
    await until(() => copy()?.events.length === 50, logs, 45000);
    const answer = await ask("PATCH", "kuvo/work-queue/items/1",
      { operation: "op-retire", priority: "high" }, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 200, answer.text);
    await until(() => copy()?.priority === "high", logs, 45000);
    assert.equal(copy().events.length, 50);
    assert.equal(copy().assigneeByUser, 1);
  });
}

test("a missing Work Queue on one computer starts empty only after confirmation", { timeout: 60000 }, async t => {
  const { computer } = await bench(t);
  const studio = await computer("Studio");
  const app = { "x-kuvo-from": "app" };
  const route = "kuvo/work-queue/start-empty";
  const first = studio.start();
  const before = studio.connect(await first.ready());
  await queueReady(before);
  assert.equal((await before("POST", "kuvo/work-queue/items", { operation: "one", title: "First" }, app)).status, 200);
  await first.stop();
  for (const name of readdirSync(queueRoot(studio)).filter(name => name.startsWith("queue.db"))) {
    rmSync(path.join(queueRoot(studio), name));
  }
  const second = studio.start();
  const ask = studio.connect(await second.ready());
  const list = () => ask("GET", "kuvo/work-queue?owner=all", undefined, app);
  await until(async () => !queueOpening(await list()), "the queue never opened");
  assert.equal((await list()).status, 500);
  const preview = await ask("POST", route, { confirm: false }, app);
  assert.equal(preview.status, 200, preview.text);
  assert.equal(preview.json.started, false);
  assert.equal((await list()).status, 500);
  // Its folder can't be written for a moment: said in plain words, and it can be tried again.
  const root = queueRoot(studio);
  renameSync(root, `${root}.away`);
  writeFileSync(root, "");
  const failed = await ask("POST", route, { confirm: true }, app);
  rmSync(root);
  renameSync(`${root}.away`, root);
  assert.equal(failed.status, 500, failed.text);
  assert.equal(failed.json.message, "The Work Queue couldn’t be started. Nothing changed. Try again in a moment.");
  assert.equal((await list()).status, 500);
  const started = await ask("POST", route, { confirm: true }, app);
  assert.equal(started.status, 200, started.text);
  assert.deepEqual((await list()).json.items, []);
  assert.equal((await ask("POST", "kuvo/work-queue/items", { operation: "two", title: "Second" }, app)).status, 200);
  assert.equal((await ask("POST", route, { confirm: true }, app)).status, 409);
  await second.stop();
  const after = studio.connect(await studio.start().ready());
  await queueReady(after);
  assert.deepEqual((await after("GET", "kuvo/work-queue?owner=all")).json.items.map(item => item.title), ["Second"]);
});
