// A beta 104 writer has no field stamps. Exercise its actual restore and history trimming.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, until } from "./adapter.mjs";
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
