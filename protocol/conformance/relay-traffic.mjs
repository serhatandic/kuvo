// Manual bandwidth measurement. Three native residents and the conformance relay.
// KUVO_BOX_BIN=... scripts/heavy.sh box node protocol/conformance/relay-traffic.mjs
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { until, write } from "./adapter.mjs";
import { saveItems } from "./queue-store.mjs";
import { setTimeout as delay } from "node:timers/promises";
import { createHash } from "node:crypto";
import path from "node:path";
import assert from "node:assert/strict";
import { createInterface } from "node:readline";

let cleanup;
const { computer, relay } = await bench({ after: fn => cleanup = fn }, { agents: true, presenceEvents: true });
let frames = {}, sent = {};
const stamp = { at: Date.now(), by: { user: true } };
const items = Array.from({ length: 300 }, (_, i) => ({
  id: "wqi_" + createHash("sha256").update(String(i)).digest("hex").slice(0, 20),
  number: i + 1, title: "Check the release on computer " + i, owner: "usr_you",
  body: "Verify that all conversations and projects are available after the update. ".repeat(4),
  status: "todo", priority: "normal", order: i, created: stamp, updated: stamp,
}));
try {
  const names = ["Studio", "Lab", "Spare"];
  const addresses = [];
  const calls = await Promise.all(names.map(async (name, i) => {
    const box = await computer(name);
    const setup = seedPeerSetup(box.home, relay.url, i + 1, 3);
    addresses[i] = Buffer.from([setup.main, setup.member, setup.spare][i].address, "base64url");
    if (!i) saveItems(path.join(box.home, "run/work-queue"), "usr_you", items);
    for (let n = 0; n < 60; n++) {
      box.agents.seed("ses_" + name + n, { title: "Review release changes for project " + n, directory: box.home });
    }
    const bot = "bot_helper" + i;
    const folder = path.join(box.home, "bots", bot);
    const at = new Date(stamp.at).toISOString();
    setup.save("bots/" + bot + "/bot.json", { kuvo: 1, id: bot, name: "Helper" + i, job: "Review releases",
      look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at });
    const session = "ses_helper" + i;
    write(path.join(folder, "session"), session);
    write(path.join(folder, "MEMORY.md"), "# Memory\n");
    box.agents.seed(session, { title: "Helper", directory: folder });
    const resident = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: resident.child.stderr }).on("line", line => {
      const match = line.match(/relay-frame (\w+)\S* (\d+)/);
      if (!match) return;
      const entry = frames[match[1]] ??= [0, 0];
      entry[0]++;
      entry[1] += Number(match[2]);
      sent[name] = (sent[name] ?? 0) + Number(match[2]);
    });
    return box.connect(await resident.ready());
  }));
  const connected = () => Promise.all(calls.map(call => until(async () =>
    (await call("GET", "kuvo/computers")).json?.computers?.filter(row => row.reach === "connected").length === 3,
    "waiting for all three", 30000)));
  await connected();
  await delay(20000);
  assert.ok(frames.agents, "build a debug resident with traffic tracing");
  for (const call of calls) {
    const result = await call("GET", "kuvo/work-queue/items/300");
    assert.equal(result.json?.item?.id, items.at(-1).id, result.text.slice(0, 150));
  }
  console.log("startup", JSON.stringify(frames));
  async function measure(name, action, ms) {
    frames = {};
    sent = {};
    const start = relay.delivered.length;
    await action();
    await delay(ms);
    console.log(name, JSON.stringify(frames), "bytes sent", sent, "delivered", relay.delivered.length - start);
    await connected();
  }
  await measure("idle", () => {}, 180000);
  await measure("one", async () => {
    const reconnect = relay.disconnect(addresses[1]);
    await delay(3000);
    reconnect();
  }, 27000);
  await measure("all", () => relay.drop(), 30000);
} finally {
  await cleanup();
}
