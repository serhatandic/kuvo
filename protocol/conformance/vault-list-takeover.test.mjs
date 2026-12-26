// The Vault's list where the main computer goes and another leads, and what those that come back bring.
import assert from "node:assert/strict";
import { test } from "node:test";
import { until } from "./adapter.mjs";
import { hasWire } from "./paired.mjs";
import {
  app, VAULT, LONG, bench, secret, shared, values, starts, joined, hear, listed, paused, names, same, add,
  brings, named, has, withoutRows, standing, takesOver, rights,
} from "./vault-list-fixture.mjs";

// A login added on Desk that the main took, though its rows never left the main, which then goes.
test("a login whose row was lost with the main stays on its computer and is added again", { skip: !hasWire(), timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  const [main, desk] = await joined(fixture);
  await add(main, "Before");
  await has(desk, ["Before"], "the first never came");
  const dropped = await withoutRows(fixture, main, desk);
  const many = named("Lost", 30);
  const brought = brings(desk, many);
  await until(() => dropped.count, "no rows were on their way", 60_000);
  await until(() => shared(desk).vaultList?.value.count > 30, "the main's signature never came", 60_000);
  await main.process.stop();
  dropped.release();
  await brought.catch(() => {});
  assert.deepEqual(await names(desk).then(all => all.filter(name => name === "Before")), ["Before"], "the last whole list still counts");
  fixture.leases.advance(400_000);
  await until(async () => (await desk.ask("GET", "kuvo/setup")).json.you.role === "primary",
    "Desk never took over", 120_000, 1000);
  await has(desk, ["Before", ...many], "not all of them are back", 120_000);
  for (const name of [many[0], many[29]]) assert.ok(await same(desk, name), name);
  // The old main comes back, and takes the new one's list.
  const back = await starts(main.computer);
  await has(back, ["Before", ...many], "the old main didn't catch up", 120_000);
  assert.ok(await same(back, many[7]));
});

test("a main computer back after weeks takes what was removed and narrowed without it, and nothing of its own is wider", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  const many = named("Shop", 60);
  assert.deepEqual((await brings(main, many)).json.failed, []);
  for (const each of [main, desk]) await has(each, many, "not all of them");
  const items = await listed(desk), of = name => items.find(item => item.name === name);
  await main.process.stop();
  await takesOver(fixture, desk);
  // More than the signed document tells of, so the old main finds it by asking.
  for (const name of many.slice(0, 20)) {
    const answer = await desk.ask("DELETE", `${VAULT}/items/${of(name).id}`, undefined, app, 60_000);
    assert.equal(answer.status, 200, answer.text);
  }
  assert.equal((await desk.ask("POST", `${VAULT}/grants`, { item: of("Shop 030").id, who: { bots: true }, how: "ask" }, app, 60_000)).status, 200);
  const now = await rights(desk);
  main = await starts(main.computer);
  for (const each of [main, desk]) await has(each, many.slice(20), "not the same", 120_000);
  await until(() => values(main).length === 40, () => `${values(main).length} passwords on the old main`, 60_000);
  assert.deepEqual(await rights(main), now);
  assert.deepEqual(await rights(desk), now);
  assert.equal((await standing(desk)).role, "primary");
});

test("what the main did alone before another took over is there everywhere once it's back, and a password changed since stays", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  const [shared, old] = [await add(main, "Shared"), await add(main, "Old")];
  await has(desk, ["Old", "Shared"], "they never came");
  const change = (each, item, word) => each.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: item.changed, values: { password: secret(word) } }, app, 60_000);
  const is = async (each, item, word) => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(word) } }, app)).json?.same === true;
  const ok = answer => assert.equal(answer.status, 200, answer.text);
  await desk.process.stop();
  ok(await change(main, shared, "newer"));
  ok(await main.ask("DELETE", `${VAULT}/items/${old.id}`, undefined, app));
  const alone = await add(main, "Alone");
  ok(await main.ask("POST", `${VAULT}/pause`, { item: alone.id, paused: true }, app));
  ok(await main.ask("POST", `${VAULT}/pause`, { paused: true }, app));
  await main.process.stop();
  desk = await starts(desk.computer);
  await takesOver(fixture, desk);
  await until(async () => (await change(desk, old, "after")).status === 200, "it can't be changed", 60_000, 500);
  main = await starts(main.computer);
  for (const each of [main, desk]) {
    await has(each, ["Alone", "Old", "Shared"], "not all of them", 120_000);
    await until(async () => await is(each, shared, "newer") && await is(each, old, "after"), "an older password", 60_000, 500);
    await until(async () => (await each.ask("GET", VAULT, undefined, app)).json.state.paused === true, "the pause is gone", 60_000, 500);
    assert.deepEqual(await paused(each), ["Alone"]);
  }
});

test("a main that took over with an older list and changed nothing gives way to the later one", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "it never came");
  await desk.process.stop();
  await add(main, "Later");
  await main.process.stop();
  desk = await starts(desk.computer);
  await takesOver(fixture, desk);
  main = await starts(main.computer);
  for (const each of [main, desk]) await has(each, ["First", "Later"], "not all of them", 120_000);
  // It leads again after a start of its own, and its Vault still takes changes.
  await main.process.stop();
  main = await starts(main.computer);
  await hear([main, desk]);
  const moved = await desk.ask("POST", "kuvo/setup/handover", { primary: main.key, epoch: (await standing(desk)).epoch }, { "x-kuvo-from": "mac" }, 60_000);
  assert.ok(moved.status < 300, moved.text);
  await until(async () => (await standing(main)).role === "primary", "it never moved", 60_000);
  await add(main, "Last");
  for (const each of [main, desk]) await has(each, ["First", "Last", "Later"], "not all of them");
});

test("a login two computers bring back has the later password, and one its main removed is gone for good", { timeout: 3 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk, spare] = await joined(fixture, 3);
  await add(main, "First");
  for (const each of [desk, spare]) await has(each, ["First"], "the first never came");
  await spare.process.stop();
  const [item, gone] = [await add(main, "Changed"), await add(main, "Removed")];
  await has(desk, ["Changed", "First", "Removed"], "they never came");
  await desk.process.stop();
  const change = await main.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: item.changed, values: { password: secret("newer") } }, app, 60_000);
  assert.equal(change.status, 200, change.text);
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${gone.id}`, undefined, app)).status, 200);
  await main.process.stop();
  // The third never heard of either, leads, and gets both from the second as they were there.
  spare = await starts(spare.computer);
  await takesOver(fixture, spare);
  await add(spare, "Later");
  desk = await starts(desk.computer);
  for (const each of [spare, desk]) await has(each, ["Changed", "First", "Later", "Removed"], "the second's never came back", 120_000);
  main = await starts(main.computer);
  const is = async each => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret("newer") } }, app)).json?.same === true;
  for (const each of [main, spare, desk]) {
    await has(each, ["Changed", "First", "Later"], "the removed one stayed", 120_000);
    await until(() => is(each), "an older password", 60_000, 500);
    await until(() => !values(each).includes(gone.id), "its password stayed", 60_000);
  }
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
