// A computer that comes back is sent what it lacks: a list it has already isn't sent again, however
// often either of the two started since, and what does go is packed from the first mail.
import assert from "node:assert/strict";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { readJSON, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };

test("a computer that comes back isn't sent the archive it has", { timeout: 180_000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const boxes = {}, runs = {}, ask = {}, said = [];
  let studio;
  for (const [index, name] of ["Studio", "Lab"].entries()) {
    boxes[name] = await computer(name);
    const setup = seedPeerSetup(boxes[name].home, relay.url, index + 1, 2);
    studio = setup.main.key;
  }
  for (let n = 0; n < 400; n++) {
    boxes.Studio.agents.seed(`ses_away${n}`, { title: `Review the release changes for project ${n}`, directory: boxes.Studio.home, metadata: { "kuvo.archived": true } });
  }
  const start = async name => {
    const run = runs[name] = boxes[name].start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const frame = line.match(/^relay-frame (\S+) (\d+)/);
      if (frame) said.push({ from: name, kind: frame[1], bytes: Number(frame[2]) });
    });
    ask[name] = boxes[name].connect(await run.ready());
  };
  const kept = () => {
    try { return readJSON(path.join(boxes.Lab.home, "run/peers", studio, "archives-v1.json")).groups.flatMap(group => group.rows).flatMap(row => row.items ?? []); }
    catch (error) { if (error.code !== "ENOENT") throw error; }
  };
  const together = () => until(async () => (await Promise.all(["Studio", "Lab"].map(name => ask[name]("GET", "kuvo/computers"))))
    .every(answer => answer.json?.computers?.filter(row => row.reach === "connected").length === 2), "the two never met", 45_000);
  // (Until nothing but the minute's mail goes.)
  const quiet = async () => { for (let before = -1; before !== said.length;) { before = said.length; await delay(4000); } };
  // (Lab's own, which is empty, is no longer than asking whether it's still there.)
  const archives = () => said.filter(frame => frame.kind === "archiveCopy" && !(frame.from === "Lab" && frame.bytes < 400));

  await start("Studio");
  await start("Lab");
  await until(() => kept()?.length === 400, "Lab never had the archive", 60_000);
  await together(); await quiet();
  assert.ok(archives().length > 0, "a debug build says what goes over the relay");

  // Studio starts again: the list it says has a new revision there, and is the same.
  for (const name of ["Studio", "Lab", "Lab"]) {
    await runs[name].stop();
    said.length = 0;
    await start(name);
    await together(); await quiet();
    assert.deepEqual(archives(), [], `after ${name} started again`);
    assert.equal(kept().length, 400);
    // (Unpacked, one list of conversations alone is more.)
    if (name === "Lab") assert.ok(said.every(frame => frame.bytes < 12_000), JSON.stringify(said.filter(frame => frame.bytes >= 12_000)));
  }

  // One archive less while Lab is away: only that goes.
  await runs.Lab.stop();
  const back = await ask.Studio("POST", "kuvo/sessions/ses_away7/archive", { archived: false }, app);
  assert.equal(back.status, 200, back.text);
  said.length = 0;
  await start("Lab");
  await until(() => kept()?.length === 399, "Lab never heard of the change", 45_000);
  await quiet();
  const change = archives();
  assert.ok(change.length > 0 && change.length <= 2 && change.every(frame => frame.bytes < 4_000), JSON.stringify(change));
});
