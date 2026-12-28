// Three debug residents, real encrypted mail and the conformance relay.
// KUVO_BOX_BIN=... scripts/heavy.sh box node protocol/conformance/reconnect.mjs
import { readSetup } from "./setup-store.mjs";
import { savedCopy } from "./peer-copies.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import path from "node:path";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { saveItems } from "./queue-store.mjs";

let cleanup;
const { computer, relay } = await bench({ after: fn => cleanup = fn }, { agents: true, presenceEvents: true });
const hash = value => createHash("sha256").update(value).digest("hex");
const stamp = { at: Date.now(), by: { user: true } };
const items = Array.from({ length: 300 }, (_, i) => ({
  id: "wqi_" + hash(String(i)).slice(0, 20), number: i + 1, title: "Check project " + i, owner: "usr_you",
  body: "Verify that all conversations and projects are available after the update. ".repeat(4),
  status: "todo", priority: "normal", order: i, created: stamp, updated: stamp,
}));
// Shared entries travel together in a single signed setup document.
const shared = Object.fromEntries(items.map(({id, body}) => ["future" + id, { sequence: 1, value: { body, name: hash(id) + hash(body + id) } }]));
const instructions = "Use the release checklist.";
const row = async call => (await call("GET", "kuvo/settings/instructions")).json.groups
  .flatMap(group => group.rows).find(r => r.id === "instructions");
// An optional previous binary runs as Lab, or as Studio with --older-main.
// Release binaries don't print the debug counters, so only check convergence there.
const older = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const olderIndex = process.argv.includes("--older-main") ? 0 : 1;
let bytes = {}, frames = {};
async function start(name, i, fresh = false) {
  const box = await computer(name, older && i === olderIndex ? boxBinary(older) : undefined);
  const setup = seedPeerSetup(box.home, relay.url, i + 1, 3, undefined, fresh ? {} : shared);
  const peer = [setup.main, setup.member, setup.spare][i];
  if (!i) {
    // (The release before has each item whole.)
    saveItems(path.join(box.home, "run/work-queue"), "usr_you", items, "own", older && i === olderIndex ? 1 : undefined);
    for (let n = 0; n < 180; n++) {
      box.agents.seed("ses_archived" + n, { title: "Review release changes for project " + n,
        directory: box.home, metadata: { "kuvo.archived": true } });
    }
    const rows = Array.from({ length: 2000 }, (_, n) => {
      const name = "release-" + n + ".pdf", file = path.join(box.home, name);
      return JSON.stringify({ formatVersion: 1, id: "lib_" + hash(file).slice(0, 24), path: file, name,
        kind: "document", type: "application/pdf", how: "attached", session: "ses_archived0", at: new Date(stamp.at - n).toISOString() });
    });
    write(path.join(box.home, "library/log.jsonl"), rows.join("\n") + "\n");
    setup.save("library/backfill.json", { done: 1 });
  }
  async function launch() {
    const resident = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: resident.child.stderr }).on("line", line => {
      const match = line.match(/relay-frame (\w+)(?:\.\S+)? (\d+)/);
      if (match) {
        bytes[match[1]] = (bytes[match[1]] ?? 0) + Number(match[2]);
        frames[match[1]] = (frames[match[1]] ?? 0) + 1;
      }
    });
    const call = box.connect(await resident.ready());
    const copy = file => {
      const copy = savedCopy(box.home, setup.main.key, file);
      if (copy || !older || i !== olderIndex) return copy;
      try { return readJSON(path.join(box.home, "run/peers", setup.main.key, file + "-v1.json")); }
      catch (error) { if (error.code !== "ENOENT") throw error; }
    };
    const link = () => readSetup(path.join(box.home, "run/link.json"));
    return { launch, call, copy, link, resident, home: box.home, address: Buffer.from(peer.address, "base64url") };
  }
  return launch();
}
try {
  const machines = await Promise.all(["Studio", "Lab", "Spare"].map((name, i) => start(name, i)));
  const [main, lab] = machines;
  async function synced(changes) {
    await Promise.all(machines.map(({call}, i) => until(async () => {
      if (!relay.has(machines[i].address)) return false;
      if ((await call("GET", "kuvo/computers")).json?.computers?.filter(row => row.reach === "connected").length !== 3) return false;
      if (!i) return true;
      const {copy, link} = machines[i];
      const queue = await call("GET", "kuvo/work-queue/items/300");
      if (changes) {
        if ((await row(call)).value !== instructions) return false;
        for (const item of items.slice(0, changes)) {
          if ((await call("GET", "kuvo/work-queue/items/" + item.id)).json?.item?.priority !== "high") return false;
        }
      }
      // A saved archive has a base and a log of changes. Ask the resident
      // for the list it has assembled from both.
      const archive = (await call("GET", "kuvo/settings/archived")).json?.groups
        ?.flatMap(g => g.rows).flatMap(r => r.items ?? [r]).filter(r => r.id.includes("ses_archived"));
      const library = copy("library")?.items;
      return queue.json?.item?.id === items.at(-1).id && link()?.setupReplica
        && archive?.length === 180 - changes && library?.length === 2000
        && library.filter(row => row.hidden).length === changes
        && items.slice(0, changes).every((_, n) =>
          !archive.some(item => item.id.endsWith("ses_archived" + n))
          && library.some(item => item.name === "release-" + n + ".pdf" && item.hidden));
    }, () => "waiting for " + i + " to catch up " + JSON.stringify(bytes), 45000, 150)));
  }
  async function measure(name, action, changes = 0) {
    bytes = {};
    frames = {};
    await action();
    await synced(changes);
    await delay(3000);
    console.log(name, JSON.stringify(bytes), "Library frames", frames.libraryCopy ?? 0);
    return bytes;
  }
  await synced(0);
  await delay(4000);
  console.log("startup", JSON.stringify(bytes));
  if (!older) assert.ok(bytes.docs && bytes.archiveCopy && bytes.libraryCopy, "requires debug traffic tracing");
  const one = await measure("member", async () => {
    const connect = relay.disconnect(lab.address);
    await until(() => !relay.has(lab.address), "Lab did not go offline");
    connect();
  });
  const all = await measure("relay", async () => {
    const start = relay.delivered.length;
    relay.drop();
    // The residents can still show one another as connected while redialling.
    await until(() => machines.every(m => relay.delivered.slice(start).some(packet =>
      packet.from.equals(m.address))), "not all three computers reconnected", 45000);
  });
  const changed = await measure("changed", async () => {
    // Cut Lab's connection with the first edit in flight. Studio has
    // sent it to both peers but only Spare has saved it.
    const resume = relay.pause(main.address, lab.address);
    let connect;
    for (let n = 0; n < 3; n++) {
      const file = path.join(main.home, "release-" + n + ".pdf");
      for (const [method, route, body] of [
        ["POST", "kuvo/library/lib_" + hash(file).slice(0, 24) + "/hide", { hidden: true }],
        ["POST", "kuvo/sessions/ses_archived" + n + "/archive", { archived: false }],
        ["PATCH", "kuvo/work-queue/items/" + items[n].id, { priority: "high" }],
      ]) {
        const result = await main.call(method, route, body, { "x-kuvo-from": "app" });
        assert.equal(result.status, 200, result.text.slice(0, 250));
      }
      if (!n) {
        await until(() => machines[2].copy("library")?.items.some(row => row.hidden),
          "Spare never got the changed Library");
        if (!older) await until(() => frames.libraryCopy >= 2, "Studio didn't send the edit to both peers");
        assert.ok(!lab.copy("library").items.some(row => row.hidden));
        connect = relay.disconnect(lab.address);
        await until(() => !relay.has(lab.address), "Lab didn't disconnect");
        resume();
      }
    }
    const at = await row(main.call);
    const saved = await main.call("PATCH", "kuvo/settings/instructions", { row: at.id, was: at.revision, value: instructions });
    assert.equal(saved.status, 200, saved.text.slice(0, 250));
    connect();
  }, 3);
  const changedFrames = frames.libraryCopy;
  await lab.resident.stop();
  const lost = await measure("lost", async () => { machines[1] = await start("Replacement", 1, true); }, 3);
  if (!older) {
    const recovered = machines[1].link();
    for (const [key, entry] of Object.entries(shared)) assert.deepEqual(recovered.shared[key], entry);
    // The missing signed values still require the full document. The
    // other lists compress below 50 KB. synced checks their actual rows.
    assert.ok(lost.docs > 50000, "signed setup");
    for (const kind of ["archiveCopy", "libraryCopy", "workQueue"]) assert.ok(lost[kind] > 0, kind);
    for (const sample of [one, all]) {
      for (const kind of ["archiveCopy", "libraryCopy", "noticeCopy", "noticeMarks"]) assert.equal(sample[kind] ?? 0, 0, kind);
      for (const kind of ["activity", "docs", "workQueue"]) assert.ok((sample[kind] ?? 0) < 16000, kind);
    }
    for (const kind of ["archiveCopy", "libraryCopy", "workQueue", "docs"]) {
      assert.ok(changed[kind] > 0 && changed[kind] < 32000, kind);
    }
    assert.ok(changedFrames <= 6 && changed.libraryCopy < 6000, "Only three Library rows changed");
    // On an update all three residents may restart, losing in-memory
    // inventories. Their complete publications are still on disk.
    await Promise.all(machines.map(m => m.resident.stop()));
    const restart = await measure("restart", async () => {
      await Promise.all(machines.map(async (m, i) => { machines[i] = await m.launch(); }));
    }, 3);
    assert.ok(restart.docs > 0 && restart.docs < 20000, "saved signed documents");
  }
} finally {
  await cleanup();
}
