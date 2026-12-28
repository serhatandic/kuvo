// A computer alone sends the relay nothing at all, and connects by itself once it isn't alone: while a
// code to add a computer runs, and until a removal is told or left with the relay.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { readJSON, relayAddress, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const fromApp = { "x-kuvo-from": "app" }, fromMac = { "x-kuvo-from": "mac" };
const quick = { KUVO_TEST_RELAY_LINGER_MS: "2000" };
const link = one => readJSON(path.join(one.home, "run", "link.json"));
const address = one => relayAddress(Buffer.from(link(one).secret, "base64url"));

async function silent(relay, leases, why, ms = 6000) {
  const before = relay.connections().dialed, calls = leases.calls.length;
  await delay(ms);
  assert.deepEqual([relay.connections().open, relay.connections().dialed - before, leases.calls.length - calls], [0, 0, 0], why);
}

/** Two computers in one setup: `Studio`, the main, and `Lab`. */
async function pair(t) {
  const { computer, relay, leases } = await bench(t);
  const studio = await computer("Studio"), lab = await computer("Lab");
  const runs = {}, ask = {};
  const start = async (name, one) => { runs[name] = one.start(undefined, quick); ask[name] = one.connect(await runs[name].ready()); };
  await start("studio", studio);
  await silent(relay, leases, "a computer alone reached for the relay");
  const code = await ask.studio("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(code.status, 201, code.text);
  await until(() => relay.has(address(studio)), "it never connected for the code", 10000);
  const joined = await lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  await start("lab", lab);
  const theirs = (await ask.lab("GET", "kuvo/setup")).json;
  assert.equal(theirs.you.role, "member");
  await until(async () => (await ask.studio("GET", "kuvo/computers", undefined, fromApp)).json.computers.find(row => row.key === theirs.you.key)?.reach === "connected",
    "the main never heard the new computer", 30000);
  return { relay, leases, studio, lab, runs, ask, start, setup: theirs.setup, key: theirs.you.key };
}

const remove = async ({ ask, key }) => {
  const removed = await ask.studio("DELETE", `kuvo/computers/${key}`, { wipe: false }, fromMac);
  assert.equal(removed.status, 200, removed.text);
};
const letGo = ({ ask, setup }) => until(async () => {
  const now = (await ask.lab("GET", "kuvo/setup")).json;
  return now?.setup && now.setup !== setup && now.you.role === "primary";
}, "the removed computer never heard it was removed", 40000);

test("a computer alone sends nothing, also while one that was removed hasn't heard of it yet", { timeout: 180000 }, async t => {
  const both = await pair(t);
  const { relay, leases, studio, lab, runs, ask, start } = both;
  await runs.lab.stop();
  await remove(both);
  await until(() => leases.removals.get(both.setup)?.[both.key], "it left nothing for the removed computer", 20000);
  await until(() => relay.connections().open === 0, "it left the removal with the relay, yet stayed connected", 20000);
  await silent(relay, leases, "a computer alone reached for the relay");
  await runs.studio.stop();
  await start("studio", studio);
  await silent(relay, leases, "it tells again what it left with the relay");
  await start("lab", lab);
  await letGo(both);
  await until(() => relay.connections().open === 0, "each is alone and has told all, yet stayed connected", 20000);
  await silent(relay, leases, "a computer alone reached for the relay");
  for (const [name, one] of [["studio", studio], ["lab", lab]]) { await runs[name].stop(); await start(name, one); }
  await silent(relay, leases, "a computer alone reached for the relay after a restart");

  // Not alone again: the same two, the other way round.
  const code = await ask.lab("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(code.status, 201, code.text);
  await until(() => relay.has(address(lab)), "it never connected for the code", 10000);
  assert.ok(!relay.has(address(studio)));
});

test("a removed computer that finished while its main was off is heard once the main is back", { timeout: 180000 }, async t => {
  const both = await pair(t);
  const { relay, leases, studio, lab, runs, start } = both;
  // (Its word that it's done never arrives: it's only said once it's written down.)
  const through = relay.intercept(address(lab), address(studio), () => Boolean(link(lab).localUnlink));
  await remove(both);
  await letGo(both);
  await runs.studio.stop();
  through();
  // Lab must stay connected even when its removal receipt goes unanswered.
  await delay(3000);
  assert.ok(relay.has(address(lab)), "its main hasn't heard it's done");
  await start("studio", studio);
  await until(() => !link(lab).localUnlink, "the main never took its word", 20000);
  await until(() => relay.connections().open === 0, "both are done, yet stayed connected", 20000);
  await silent(relay, leases, "a computer alone reached for the relay");
});

test("a removed computer that didn't hear its main knows it's done finds it again, even after a restart", { timeout: 180000 }, async t => {
  const both = await pair(t);
  const { relay, leases, studio, lab, runs, start } = both;
  // (The main writes down that it's done, and its answer never arrives.)
  const answers = relay.intercept(address(studio), address(lab), () => Boolean(link(studio).removalsUnheard));
  await remove(both);
  await letGo(both);
  await until(() => link(studio).removalsUnheard, "the main never took its word", 20000);
  await runs.lab.stop();
  answers();
  await runs.studio.stop();
  await start("studio", studio);
  // A restart must not make Studio disconnect before Lab has heard the answer.
  await delay(6000);
  assert.ok(relay.has(address(studio)), "the removed computer still waits for its answer");
  assert.ok(link(lab).localUnlink, "it heard after all");
  await start("lab", lab);
  await until(() => !link(lab).localUnlink, "it never heard", 20000);
  await until(() => relay.connections().open === 0, "both know, yet stayed connected", 20000);
  assert.equal(link(studio).removalsUnheard, undefined);
  await silent(relay, leases, "a computer alone reached for the relay");
});
