// Joining through the desktop uses the private approval service on both computers.
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";

async function desktops(t) {
  const { createServer } = await import("node:http");
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  let offset = 0, offline = false;
  const codes = new SetupCodes(() => Date.now() + offset);
  let requests = 0;
  const server = createServer((request, response) => {
    requests++;
    if (offline) return response.writeHead(503).end();
    return codes.handle(request, response, "127.0.0.1");
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const configure = () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) });
  const { computer, leases } = await bench(t);
  const homes = {}, residents = {};
  const desktop = async name => {
    const box = await computer(name, undefined, configure);
    homes[name] = box.home;
    const resident = box.start();
    const client = box.connect(await resident.ready());
    residents[name] = { box, resident, client };
    return client;
  };
  const main = await desktop("Studio");
  await desktop("Workshop");
  const setup = async ask => (await ask("GET", "kuvo/setup")).json;
  const route = "kuvo/computers/join";
  const post = async (ask, path, body) => {
    const result = await ask("POST", path, body, { "x-kuvo-from": "app" });
    assert.ok([200, 201].includes(result.status), result.text);
    return result.json;
  };
  const join = (action = "status", code, ask = residents.Workshop.client) => post(ask, route, {action, code});
  const waitFor = async state => {
    let last;
    return until(async () => (last = await join()).state === state && last, () => JSON.stringify({state, last}));
  };
  const issue = () => post(main, "kuvo/computers/add/code", {short: true});
  return {
    leases, homes, residents, desktop, main, setup, route, post, join, waitFor, issue,
    get requests() { return requests; },
    set offset(ms) { offset = ms; },
    set offline(value) { offline = value; },
  };
}

test("a desktop withdraws a request before approval", async t => {
  const {main, residents, issue, join, setup, post, waitFor} = await desktops(t);
  const app = residents.Workshop.client;
  const before = await setup(app);
  const {code, ticket} = await issue();
  await join("request", code);
  await waitFor("waiting");
  const pairing = "kuvo/computers/add/pairing";
  const pending = await post(main, pairing, {ticket, action: "poll"});
  assert.equal(pending.state, "request");
  assert.equal((await join("withdraw")).state, "ready");
  const pair = action => main("POST", pairing, {ticket, action, request: pending.request}, { "x-kuvo-from": "app" });
  await until(async () => (await pair("poll")).status === 409, "The approval stayed open");
  assert.equal((await pair("approve")).status, 409);
  assert.equal((await join()).state, "ready");
  assert.equal((await setup(app)).setup, before.setup);
});

test("a desktop joins through approval without replacing another setup", { timeout: 90000 }, async t => {
  const service = await desktops(t);
  const {leases, homes, residents, desktop, main, setup, route, post, join, waitFor, issue} = service;
  const app = (...args) => residents.Workshop.client(...args);
  const original = await setup(main), before = await setup(app);
  const info = await app("GET", "kuvo/info");
  assert.equal(info.status, 200, info.text);
  assert.ok(info.json.features.includes("computers.join"), "The joining computer advertises desktop enrollment");
  const ready = await join();
  assert.equal(ready.state, "ready", ready.message);
  const link = path.join(homes.Workshop, "run", "link.json");
  const standalone = readSetup(link);
  const kept = path.join(homes.Workshop, "attachments", "local.txt");
  write(kept, "already here");
  assert.equal((await app("POST", route, {action: "status"})).status, 403);
  assert.equal((await join("request", "K7QF-2MXD-AB2H")).state, "invalid");
  assert.equal(service.requests, 0);
  const expired = await issue();
  await until(() => leases.leaseFor(original.setup), "Waiting for Studio’s lease");
  service.offset = 900001;
  await join("request", expired.code);
  await waitFor("expired");
  service.offset = 0;
  for (const action of ["deny", "approve"]) {
    const {code, ticket} = await issue();
    await join("request", code.replaceAll("-", "").toLowerCase());
    const waiting = await waitFor("waiting");
    const pair = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket, action, request});
    const pending = await pair("poll");
    assert.equal(pending.name, "Workshop");
    assert.ok(pending.system && pending.source);
    assert.match(waiting.number, /^\d{3} \d{3}$/);
    assert.equal(pending.number, waiting.number);
    assert.equal((await setup(main)).computers.length, 1);
    assert.equal((await setup(app)).setup, before.setup);
    assert.deepEqual(await join("request", code), waiting);
    assert.deepEqual(await join("reset"), waiting);
    if (action === "deny") {
      service.offline = true;
      await waitFor("offline");
      service.offline = false;
    }
    const result = await pair(action, pending.request);
    if (action === "deny") {
      await waitFor("denied");
      assert.equal((await setup(app)).setup, before.setup);
      await join("request", code);
      await waitFor("expired");
    } else {
      const joined = await waitFor("joined");
      assert.equal(joined.primary, "Studio");
      assert.equal(result.key, before.you.key);
      assert.equal((await setup(app)).setup, original.setup);
      assert.equal((await setup(app)).you.key, before.you.key);
      assert.equal((await setup(main)).computers.length, 2);
      assert.equal((await join("request", code)).state, "blocked");
      assert.equal((await join("status", undefined, main)).state, "blocked");
      assert.equal((await setup(app)).setup, original.setup);
    }
    assert.equal(fs.readFileSync(kept, "utf8"), "already here");
  }

  const key = before.you.key;
  const removed = await main("POST", `kuvo/computers/${key}/unlink`,
    { operation: Buffer.alloc(16, 43).toString("base64url") }, { "x-kuvo-from": "app" });
  assert.equal(removed.status, 200, removed.text);
  await until(() => {
    const state = readSetup(link);
    return state.departedKey === key && state.setup?.role === "primary" && !state.localUnlink;
  }, "Workshop did not finish unlinking", 30000);
  const next = await issue();
  const count = service.requests;
  const again = await join("status");
  assert.equal(again.state, "ready", JSON.stringify(again));
  const retired = readSetup(link);
  assert.equal((await join("request", "K7QF-2MXD-AB2H")).state, "invalid");
  assert.equal((await setup(app)).you.key, key);

  // Fail the new signer's checkpoint write after generating the replacement keys.
  const checkpoints = path.join(homes.Workshop, "run", "setup-checkpoints");
  fs.renameSync(checkpoints, checkpoints + ".saved");
  try {
    write(checkpoints, "unavailable");
    await join("request", next.code);
    await waitFor("blocked");
    assert.equal((await setup(app)).you.key, key);
    const unchanged = readSetup(link);
    for (const field of ["key", "sign", "secret", "setup", "keyNow"]) {
      assert.deepEqual(unchanged[field], retired[field], field);
    }
    assert.equal(service.requests, count, "The new code must still be available");
  } finally {
    fs.unlinkSync(checkpoints);
    fs.renameSync(checkpoints + ".saved", checkpoints);
  }
  const { box, resident } = residents.Workshop;
  await resident.stop();
  const recovered = box.start();
  residents.Workshop.client = box.connect(await recovered.ready());
  assert.equal((await setup(app)).you.key, key);
  // An earlier installer could leave an edit sealed by a retired identity.
  const held = path.join(homes.Workshop, "run", "bots-held", "bot_far1.json");
  const damaged = path.join(path.dirname(held), "bot_far2.json");
  write(damaged, "unreadable");
  // The edit and refusal were sealed by the computer that was removed.
  const seal = (secret, parts) => {
    const key = createHmac("sha256", Buffer.from(secret, "base64url")).update("kuvo bot edits held").digest();
    return createHmac("sha256", key).update(JSON.stringify(parts)).digest("base64url");
  };
  const edit = { id: "bte_1234567890123456", bot: "bot_far1", to: original.you.key,
    change: { name: "Held" }, since: 1, at: 2 };
  const parts = [edit.id, edit.bot, edit.to, null, edit.change, null, false, 1, 2];
  write(held, JSON.stringify({ ...edit, seal: seal(retired.secret, parts) }));
  const refused = path.join(path.dirname(held), "refused.json");
  const refusals = [{ bot: "bot_other", box: "other", computer: "Other", at: Date.now(), message: "Already gone" }];
  write(refused, JSON.stringify({ refused: refusals, seal: seal(retired.secret, refusals) }));
  await join("request", next.code);
  const comparing = await waitFor("waiting");
  const renewed = readSetup(link);
  for (const field of ["key", "sign", "secret", "keyNow"]) {
    assert.notEqual(renewed[field], retired[field], field);
  }
  assert.equal((await setup(main)).computers.length, 1);
  assert.ok(!fs.existsSync(damaged));
  assert.equal(fs.readFileSync(path.join(path.dirname(held), "set-aside", "bot_far2.json"), "utf8"), "unreadable");
  const stopped = readJSON(held);
  assert.ok(stopped.stopped);
  assert.equal(stopped.change.name, "Held");
  const valid = (record, value) => assert.ok([record.seal, record.nextSeal].includes(seal(renewed.secret, value)));
  valid(stopped, [...parts, stopped.stopped]);
  valid(readJSON(refused), refusals);
  const rejoin = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: next.ticket, action, request});
  const applicant = await rejoin("poll");
  assert.equal(applicant.number, comparing.number);
  await rejoin("deny", applicant.request);
  await waitFor("denied");
  assert.equal((await setup(main)).computers.length, 1);
  const returning = await issue();
  await join("request", returning.code);
  await waitFor("waiting");
  const allow = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: returning.ticket, action, request});
  const approval = await allow("poll");
  const approved = await allow("approve", approval.request);
  assert.equal(approved.key, renewed.keyNow);
  assert.equal((await waitFor("joined")).primary, "Studio");
  assert.equal((await setup(app)).setup, original.setup);
  assert.equal((await setup(app)).you.key, renewed.keyNow);
  // The main uses this origin to restore Work Queue links to local sessions.
  const members = readSetup(path.join(homes.Studio, "run", "link.json")).shared.membershipAndAccess.value;
  const returned = members.boxes.find(peer => peer.key === renewed.keyNow);
  assert.equal(returned.joinedWork.previous, key);
  assert.equal(returned.joinedWork.setup, retired.setup.id);
  assert.equal(fs.readFileSync(kept, "utf8"), "already here");
  // The resident, not just the temporary enrollment connection, must
  // receive authenticated mail on the new address without a restart.
  const secondRemoval = await main("POST", `kuvo/computers/${renewed.keyNow}/unlink`,
    { operation: Buffer.alloc(16, 44).toString("base64url") }, { "x-kuvo-from": "app" });
  assert.equal(secondRemoval.status, 200, secondRemoval.text);
  await until(() => {
    const state = readSetup(link);
    return state.departedKey === renewed.keyNow && state.setup?.role === "primary" && !state.localUnlink;
  }, "Workshop did not receive mail on its new identity", 30000);
  await recovered.stop();

  // A restored standalone copy predating removal cannot know its key was
  // retired. The main rejects that key after the local reservation.
  const restored = await issue();
  seedEarlierSetup(link, standalone);
  residents.Workshop.client = box.connect(await box.start().ready());
  await join("request", restored.code);
  await waitFor("waiting");
  const pair = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: restored.ticket, action, request});
  const pending = await pair("poll");
  await pair("approve", pending.request);
  const rejection = await waitFor("blocked");
  assert.match(rejection.message, /new identity/);
  const after = readSetup(link);
  assert.equal(after.setup.id, standalone.setup.id);
  assert.ok(!after.installerClaim && !after.joinWork, "An unsuccessful enrollment must release the reservation");
  assert.equal((await join("reset")).state, "ready");
  const other = await desktop("Spare");
  const target = await setup(other);
  const retry = await post(other, "kuvo/computers/add/code", {short: true});
  await until(() => leases.leaseFor(target.setup), "Waiting for Spare’s lease");
  await join("request", retry.code);
  await waitFor("waiting");
  const decide = (action, request) => post(other, "kuvo/computers/add/pairing", {ticket: retry.ticket, action, request});
  const second = await decide("poll");
  await decide("approve", second.request);
  assert.equal((await waitFor("joined")).primary, "Spare");
  assert.equal((await setup(app)).setup, target.setup);
  assert.equal(fs.readFileSync(kept, "utf8"), "already here");
});
