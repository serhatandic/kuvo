// What the Vault's list has once a main is back: one that was away, one put back from a backup, and old ones.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { isDeepStrictEqual } from "node:util";
import { until } from "./adapter.mjs";
import { announcedAgents } from "./peer-fixture.mjs";
import {
  app, VAULT, LONG, LEASE, MINUTE, bench, secret, shared, values, starts, joined, hear, listed, paused,
  add, brings, named, has, without, takesOver, rights, pending, counted, backup,
} from "./vault-list-fixture.mjs";

for (const away of [false, true]) test(away
  ? "a main put back from a backup that went on alone still gets what it said before that, once the other computer is back"
  : "a main put back from a backup hears what it said since, and nothing of that is undone", { timeout: 3 * LONG }, async t => {
  // (What two computers say at rest is counted: with the lease as it is.)
  const fixture = await bench(t, away ? LEASE : MINUTE);
  let [main, desk, spare] = await joined(fixture, 3);
  const ok = answer => assert.equal(answer.status, 200, answer.text);
  const many = named("Shop", 300);
  assert.deepEqual((await brings(main, many)).json.failed, []);
  const [mail, gone, open, bank] = [await add(main, "Mail"), await add(main, "Gone"), await add(main, "Open"), await add(main, "Bank")];
  // For after it was put back: changed twice, changed and then removed, removed and then changed.
  const [twice, end, stays] = [await add(main, "Twice"), await add(main, "End"), await add(main, "Stays")];
  ok(await main.ask("POST", `${VAULT}/grants`, { item: open.id, who: { bots: true }, how: "own" }, app));
  const instructions = "kuvo/settings/instructions";
  const writes = async (each, value) => {
    const at = (await each.ask("GET", instructions)).json.groups[0].rows[0];
    ok(await each.ask("PATCH", instructions, { row: at.id, was: at.revision, value }));
  };
  const says = each => shared(each).setupInstructions?.value.text;
  await writes(main, "Before the backup.");
  const all = [...many, "Bank", "Gone", "Mail", "Open", "Twice", "End", "Stays"];
  await has(desk, all, "they never came");
  await until(() => says(desk) === "Before the backup.", "the instructions never came");
  const before = await rights(main);
  await spare.process.stop();
  await main.process.stop();
  const putBack = backup(main);
  main = await starts(main.computer);
  await hear([main, desk]);

  const is = async (each, item, word) => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(word) } }, app)).json?.same === true;
  const change = async (item, word) => {
    const { changed } = (await listed(main)).find(each => each.id === item.id);
    ok(await main.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: changed, values: { password: secret(word) } }, app, 60_000));
  };
  const remove = async item => ok(await main.ask("DELETE", `${VAULT}/items/${item.id}`, undefined, app));
  await change(mail, "newer");
  await remove(gone);
  if (away) {
    ok(await main.ask("POST", `kuvo/computers/${spare.key}/unlink`, { operation: Buffer.alloc(16, 71).toString("base64url") }, { "x-kuvo-from": "mac" }));
    await change(twice, "second");
    await change(end, "second");
    await remove(stays);
  }
  ok(await main.ask("POST", `${VAULT}/grants`, { item: open.id, who: { bots: true }, how: null }, app));
  ok(await main.ask("POST", `${VAULT}/pause`, { item: bank.id, paused: true }, app));
  await writes(main, "After the backup.");
  await writes(main, "The last ones.");
  const left = all.filter(name => name !== "Gone" && !(away && name === "Stays")), now = await rights(main), rightsOf = all => all.filter(grant => grant.includes(open.id));
  assert.notDeepEqual(rightsOf(now), rightsOf(before));
  await has(desk, left, "the removal never came");
  await until(async () => await is(desk, mail, "newer") && says(desk) === "The last ones." && (await paused(desk)).length === 1, "the changes never came", 60_000, 300);
  await main.process.stop();
  if (away) await desk.process.stop();
  putBack();
  const carried = counted(fixture, [main, desk]), start = carried();
  main = await starts(main.computer);
  const more = [];
  if (away) {
    assert.ok(await is(main, mail, "Mail"), "it isn't from before");
    await change(twice, "third");
    await remove(end);
    await change(stays, "third");
    left.splice(left.indexOf("End"), 1, "Stays");
    // More than it had said in between, so its numbers are past those the other one has.
    for (const name of named("Later", 8)) more.push((await add(main, name)).name);
    for (let n = 0; n < 4; n++) await writes(main, `Written after it was put back, ${n}.`);
    desk = await starts(desk.computer);
  }
  await hear([main, desk]);
  for (const each of [main, desk]) {
    await has(each, [...left, ...more], "not as it was", 120_000);
    await until(() => is(each, mail, "newer"), "the older password is back", 60_000, 500);
    await until(async () => (await paused(each)).includes("Bank"), "the pause is gone", 60_000, 500);
    await until(() => says(each) === (away ? "Written after it was put back, 3." : "The last ones."), () => `the older instructions are back: ${says(each)}`, 60_000, 300);
    if (away) for (const item of [twice, stays]) await until(() => is(each, item, "third"), `${item.name} has an older password`, 60_000, 500);
    assert.equal(shared(each).membershipAndAccess.value.boxes.some(row => row.key === spare.key), !away, "the removed computer is back");
    await until(async () => isDeepStrictEqual(rightsOf(await rights(each)), rightsOf(now)), "the permission is back", 60_000, 500);
  }
  await until(() => !values(main).includes(gone.id) && !values(desk).includes(gone.id), "the removed one's password stayed", 60_000);
  if (!away) {
    // Include late repair traffic after both copies look right.
    await new Promise(done => setTimeout(done, 8_000));
    const settled = carried();
    const sent = { messages: settled.messages - start.messages, bytes: settled.bytes - start.bytes };
    t.diagnostic(`to put it right: ${JSON.stringify(sent)}`);
    // (With 300 logins and who may use them. The start of a computer is in it.)
    assert.ok(sent.messages <= 200 && sent.bytes <= 400_000, `to put it right took ${JSON.stringify(sent)}`);
    // (Past the time after which a main that says nothing is told again.)
    await new Promise(done => setTimeout(done, 75_000));
    const last = carried(), rest = { messages: last.messages - settled.messages, bytes: last.bytes - settled.bytes };
    t.diagnostic(`after that: ${JSON.stringify(rest)}`);
    // (What two computers say each minute, and none of the setup's values.)
    assert.ok(rest.messages <= 12 && rest.bytes <= 8_000, `it goes on about it: ${JSON.stringify(rest)}`);
  }
  // It goes on as any other.
  await add(main, "Next");
  await has(desk, [...left, ...more, "Next"], "it stopped following", 60_000);
});

test("of what old mains and others bring back, whoever comes first, the latest password counts, also over an earlier removal", { timeout: 4 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, second, old, last] = await joined(fixture, 4);
  await add(main, "First");
  for (const each of [second, old, last]) await has(each, ["First"], "the first never came");
  await last.process.stop();
  const [shop, bank] = [await add(main, "Shop"), await add(main, "Bank")];
  for (const each of [second, old]) await has(each, ["Bank", "First", "Shop"], "they never came");
  await old.process.stop();
  const changes = async (from, item, name) => {
    const now = (await listed(from)).find(each => each.id === item.id);
    const answer = await from.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: now.changed, values: { password: secret(name) } }, app, 60_000);
    assert.equal(answer.status, 200, answer.text);
  };
  const is = async (each, item, name) => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(name) } }, app)).json?.same === true;
  await changes(main, shop, "newer shop");
  await until(() => is(second, shop, "newer shop"), "the change never came", 60_000, 500);
  await second.process.stop();
  // The first removes one alone; the second, next to lead, hasn't heard and changes it, alone too.
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${bank.id}`, undefined, app)).status, 200);
  await main.process.stop();
  second = await starts(second.computer);
  await takesOver(fixture, second);
  await changes(second, bank, "newer bank");
  await second.process.stop();
  // The last one leads without either item. The older of everything comes first.
  last = await starts(last.computer);
  await takesOver(fixture, last);
  await add(last, "Later");
  old = await starts(old.computer);
  await has(last, ["Bank", "First", "Later", "Shop"], "they never came back", 120_000);
  assert.ok(await is(last, shop, "Shop") || await is(old, shop, "Shop"), "it isn't the older one");
  main = await starts(main.computer);
  await has(last, ["First", "Later", "Shop"], "the removal never came", 120_000);
  // Both that led alone did so as the setup's second main. Only now does a third come, who heard one.
  await has(old, ["First", "Later", "Shop"], "the removal never came", 120_000);
  for (const each of [main, last]) await each.process.stop();
  await takesOver(fixture, old);
  [second, main, last] = [await starts(second.computer), await starts(main.computer), await starts(last.computer)];
  for (const each of [old, second, main, last]) {
    await has(each, ["Bank", "First", "Later", "Shop"], "the changed one stayed away", 120_000);
    await until(() => is(each, shop, "newer shop"), "an older password of the shop", 60_000, 500);
    await until(() => is(each, bank, "newer bank"), "an older password of the bank", 60_000, 500);
  }
});

test("a login that waited for the main stays while the main can't take it, and comes in under another name where its own is taken", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  const gone = await add(main, "Gone");
  await has(desk, ["First", "Gone"], "it never came");
  const held = await without(fixture, desk, main, /"kind":"propose"/, { silent: true });
  const answer = await desk.ask("POST", `${VAULT}/items`, { kind: "login", name: "Typed", sites: ["example.test"], values: { password: secret("Typed") } }, app, 60_000);
  assert.equal(answer.status, 503, answer.text);
  assert.equal(pending(desk).length, 1);
  // It holds up nothing else.
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${gone.id}`, undefined, app)).status, 200);
  await until(() => !values(desk).includes(gone.id), "the removed one's password stayed", 90_000, 500);
  assert.equal(pending(desk).length, 1);
  // The main now knows of a computer that's older than the Vault's shared changes, as that one said it earlier.
  const typed = await main.ask("POST", `${VAULT}/items`, { kind: "login", name: "Typed", sites: ["other.example.test"], values: { password: secret("Other") } }, app);
  assert.equal(typed.status, 200, typed.text);
  await main.process.stop();
  const file = path.join(main.computer.home, "run/peer-agents.json");
  const heard = announcedAgents(main.computer.home), was = heard[desk.key];
  fs.writeFileSync(file, JSON.stringify({ ...heard, [desk.key]: { ...was, at: was.at - 1, features: was.features.filter(name => name !== "vault.grants-default") } }));
  main = await starts(main.computer);
  const refused = await without(fixture, main, desk, /"kind":"answer".*"status":409/, { lets: true });
  held.like = null;
  await until(() => refused.count > 1, "the main never refused it twice", 90_000, 200);
  assert.equal(pending(desk).length, 1, "its only copy went");
  refused.release();
  held.release();
  // Updated, it's the desk that the main waited for.
  await desk.process.stop();
  desk = await starts(desk.computer);
  for (const each of [main, desk]) {
    await has(each, ["First", "Typed", "Typed (Lab)"], "it never came in", 90_000);
    const item = (await listed(each)).find(item => item.name === "Typed (Lab)");
    assert.ok((await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret("Typed") } }, app)).json.same);
  }
  await until(() => pending(desk).length === 0, "it still waits");
});
