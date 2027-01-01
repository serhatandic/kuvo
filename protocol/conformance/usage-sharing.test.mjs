// Real residents and installers, local relay, account, rental broker and analytics capture.
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";
import { readSetup } from "./setup-store.mjs";

async function captureUsage(t) {
  const received = [];
  const capture = createServer(async (request, response) => {
    const body = [];
    for await (const chunk of request) body.push(chunk);
    received.push(...JSON.parse(Buffer.concat(body)).events);
    response.writeHead(202).end("{}");
  });
  capture.listen(0, "127.0.0.1");
  await once(capture, "listening");
  t.after(() => capture.close());
  const local = extra => () => ({
    ...extra,
    KUVO_TEST_ANALYTICS_URL: `http://127.0.0.1:${capture.address().port}/analytics/v1/batch`,
    KUVO_TEST_ANALYTICS_BATCH_MS: "0",
  });
  return { received, local };
}

test("only the computer that started the setup supplies a country after a sandbox joins and the main changes", {
  timeout: 120000,
}, async t => {
  const { received, local } = await captureUsage(t);
  const sandbox = await rentedSandbox(t);
  const { computer, leases } = await bench(t, { handover: true });
  const desk = await computer("Desk", undefined, local(sandbox.mainEnv));
  const server = await computer("Server", undefined, local());
  const guest = await computer("Guest", undefined, local(sandbox.guestEnv), { canonical: true });
  const app = { "x-kuvo-from": "app" };
  const originalRun = desk.start();
  const first = desk.connect(await originalRun.ready());
  const note = await first("PUT", "kuvo/analytics", { noted: true }, app);
  assert.equal(note.status, 200, note.text);
  const original = (await first("GET", "kuvo/setup")).json;
  const offer = await first("POST", "kuvo/computers/add/code", {}, app);
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(original.setup), "Desk never took the lease");
  const joined = await server.join(offer.json.code);
  assert.equal(joined.code, 0, joined.log);
  const second = server.connect(await server.start().ready());
  await sandbox.rent(first);
  const rented = await guest.command(["install", "--rental-join"]);
  assert.equal(rented.code, 0, rented.log);
  sandbox.service.ready(sandbox.rental.key);
  const third = guest.connect(await guest.start().ready());

  const sample = async ask => {
    await until(async () => {
      const { json } = await ask("GET", "kuvo/analytics", undefined, app);
      return json?.setupWide && json.sending && !json.why;
    }, "sharing never started", 30000);
    const at = received.length;
    const events = [{ name: "notification_acted", properties: { kind: "turn_done" } }];
    const sent = await ask("POST", "kuvo/analytics/events", { events }, app);
    assert.equal(sent.status, 202, sent.text);
    const event = await until(() => received.slice(at).find(e => e.name === "notification_acted"),
      "the event never reached the capture server");
    return event.properties;
  };
  const before = [await sample(first), await sample(second), await sample(third)];
  assert.equal(new Set(before.map(p => p.install_id)).size, 3);
  assert.equal(new Set(before.map(p => p.setup_id)).size, 1);
  assert.deepEqual(before.map(p => p.setup_origin), [true, false, false]);
  const primary = (await second("GET", "kuvo/setup")).json.you.key;
  let result;
  await until(async () => (result = await first("POST", "kuvo/setup/handover",
    { primary, epoch: original.epoch }, app, 30000)).status === 202, () => result.text, 45000);
  for (const [i, ask] of [first, second, third].entries()) {
    await until(async () => (await ask("GET", "kuvo/setup")).json.primary?.key === primary,
      "the new main was never confirmed", 30000);
    assert.deepEqual(await sample(ask), before[i]);
  }
  await originalRun.stop();
  const operation = Buffer.alloc(16, 55).toString("base64url");
  const removed = await second("POST", `kuvo/computers/${original.you.key}/unlink`, { operation }, app);
  assert.equal(removed.status, 200, removed.text);
  assert.equal(removed.json.removal.accessRemoved, true);
  assert.deepEqual(await sample(second), before[1]);
  assert.deepEqual(await sample(third), before[2]);
  for (const { properties } of received) {
    assert.equal(properties.setup_id, before[0].setup_id);
    assert.equal(properties.setup_origin, properties.install_id === before[0].install_id);
  }
});

for (const older of new Set([undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN])) {
  const to = older ? path.basename(older) : "a current main";
  test(`a member that missed off and on sends only new usage after reconnecting to ${to}`, { timeout: 120000 }, async t => {
    const { received, local } = await captureUsage(t);
    const { computer, relay, leases } = await bench(t);
    const main = await computer("Studio", older ? boxBinary(older) : undefined, () => ({ DO_NOT_TRACK: "1" }));
    const member = await computer("Lab", undefined, local());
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
    await until(() => received.some(event => event.name === "notification_acted"), "new events never reached the capture server");
    const names = received.map(event => event.name);
    assert.ok(!names.includes("agent_crashed"), names.join(", "));
    assert.ok(received.every(event => event.properties.setup_origin === false));
  });
}
