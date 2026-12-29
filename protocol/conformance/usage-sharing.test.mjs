// What a member sends after it misses both changes to the setup's switch.
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { readSetup } from "./setup-store.mjs";

for (const older of new Set([undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN])) {
  const to = older ? path.basename(older) : "a current main";
  test(`a member that missed off and on sends only new usage after reconnecting to ${to}`, { timeout: 120000 }, async t => {
    const names = [];
    const capture = createServer(async (request, response) => {
      const body = [];
      for await (const chunk of request) body.push(chunk);
      names.push(...JSON.parse(Buffer.concat(body)).events.map(event => event.name));
      response.writeHead(202).end("{}");
    });
    capture.listen(0, "127.0.0.1");
    await once(capture, "listening");
    t.after(() => capture.close());
    const { computer, relay, leases } = await bench(t);
    const main = await computer("Studio", older ? boxBinary(older) : undefined, () => ({ DO_NOT_TRACK: "1" }));
    const member = await computer("Lab", undefined, () => ({
      KUVO_TEST_ANALYTICS_URL: `http://127.0.0.1:${capture.address().port}/analytics/v1/batch`,
      KUVO_TEST_ANALYTICS_BATCH_MS: "0",
    }));
    const seeded = seedPeerSetup(main.home, relay.url, 1, 2);
    seedPeerSetup(member.home, relay.url, 2, 2);
    const { setup } = readSetup(path.join(main.home, "run/link.json"));
    leases.seed({ id: setup.id, primary: seeded.main.key, sign: seeded.main.sign },
      Object.fromEntries(seeded.rows.map(row => [row.key, row.sign])), 1);
    const ask = main.connect(await main.start().ready());
    const app = { "x-kuvo-from": "app" };
    const set = async enabled => {
      const answer = await ask("PUT", "kuvo/analytics", { enabled, noted: true }, app);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.enabled, enabled);
    };
    const connected = async run => {
      const local = member.connect(await run.ready());
      await until(async () => {
        const { json } = await local("GET", "kuvo/analytics", undefined, app);
        return json?.setupWide && json.sending && !json.why;
      }, "sharing never started", 30000);
      return local;
    };
    const first = member.start();
    await until(() => leases.leaseFor(setup.id), "the main computer did not take its lease");
    await set(true);
    await connected(first);
    await first.stop();
    await set(false);
    // The local crash queue can be written independently of whether the main was heard.
    write(path.join(member.home, "run/analytics/queue.jsonl"),
      JSON.stringify({ name: "agent_crashed", at: Date.now(), properties: {} }) + "\n");
    await set(true);
    const again = await connected(member.start());
    const event = { name: "notification_acted", properties: { kind: "turn_done" } };
    assert.equal((await again("POST", "kuvo/analytics/events", { events: [event] }, app)).status, 202);
    await until(() => names.includes("notification_acted"), "new events never reached the capture server");
    assert.ok(!names.includes("agent_crashed"), names.join(", "));
  });
}
