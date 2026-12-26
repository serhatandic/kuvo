// The Vault's list where another computer leads from then on, also in the middle of an import.
import assert from "node:assert/strict";
import { test } from "node:test";
import { until } from "./adapter.mjs";
import { hasWire } from "./paired.mjs";
import {
  app, VAULT, LONG, bench, secret, shared, values, waiting, starts, joined, hear, listed, paused, names,
  same, add, brings, named, has, withoutRows, standing, takesOver, rights,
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

test("the main computer changes in the middle of an import, and every login is there once", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "the first never came");
  let all = ["First"];
  for (const [n, wait] of [0, 60, 200].entries()) {
    const some = named(`Round ${n}`, 400), from = n % 2 ? main : desk;
    const brought = brings(from, some);
    await until(() => waiting(from) || values(from).length > all.length, "it never started", 30_000, 5);
    await new Promise(done => setTimeout(done, wait));
    const { epoch } = await standing(main);
    const moved = await main.ask("POST", "kuvo/setup/handover", { primary: desk.key, epoch }, { "x-kuvo-from": "mac" }, 60_000);
    assert.ok(moved.status < 300, moved.text);
    await until(async () => (await standing(desk)).role === "primary", "it never moved", 60_000);
    const { json } = await brought;
    // (What wasn't answered in time is said not to be added yet, and is added by itself.)
    t.diagnostic(`round ${n}: ${json.added?.length} added, ${json.failed?.length} not yet, ${json.failed?.[0]?.reason}`);
    all = [...all, ...some];
    for (const each of [main, desk]) await has(each, all, "not all of them", 120_000);
    for (const each of [main, desk]) {
      await until(() => !waiting(each) && values(each).length === all.length, () => `${values(each).length} passwords`, 60_000);
      assert.ok(await same(each, some[399]));
    }
    [main, desk] = [desk, main];
  }
});
