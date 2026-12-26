// Many logins at once in the Vault's list, where a box dies, joins or leads another way halfway.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { relayAddress, until } from "./adapter.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { readSetup } from "./setup-store.mjs";
import {
  LONG, LEASE, bench, linkFile, values, waiting, noPassword, starts, joined, hear, listed, names, same, add,
  brings, named, has, standing, rights,
} from "./vault-list-fixture.mjs";

test("an import that's killed halfway ends with every login whole or not there, on both", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "the first never came");
  for (const [n, wait] of [40, 150, 400].entries()) {
    const some = named(`Round ${n}`, 400);
    const began = Date.now();
    const brought = brings(n % 2 ? main : desk, some).then(answer => answer.json, error => String(error)).then(said =>
      t.diagnostic(`round ${n}: answered after ${Date.now() - began} ms: ${said.added?.length} added, ${said.failed?.length ?? said} not, ${said.failed?.[0]?.reason}`));
    await until(() => fs.existsSync(path.join((n % 2 ? main : desk).computer.home, "box/vault/copy-batches-v1")), "it never started", 30_000, 5).catch(() => {});
    await new Promise(done => setTimeout(done, wait));
    const which = n % 2 ? desk : main;
    which.process.child.kill("SIGKILL");
    await which.process.exited;
    [main, desk].forEach(noPassword);
    // (Back at once: how long the other waits for one that stays away isn't this test's.)
    const from = Date.now();
    const again = await starts(which.computer);
    if (which === main) main = again; else desk = again;
    await hear([main, desk]);
    await brought;
    let a = [], b = [];
    await until(async () => {
      [a, b] = [await names(main), await names(desk)];
      return JSON.stringify(a) === JSON.stringify(b) && a.length === (await listed(main)).length
        && [main, desk].every(each => !waiting(each) && values(each).length === a.length);
    }, () => `they differ: ${[a.length, b.length, values(main).length, values(desk).length, waiting(main), waiting(desk)]}`, 90_000, 1000);
    const wanted = a;
    assert.equal(wanted.filter(name => name.startsWith(`Round ${n}`)).length % 400, 0, "an import comes whole");
    t.diagnostic(`round ${n}: ${wanted.length} logins, the same on both ${Date.now() - from} ms after the start`);
    assert.ok(wanted.includes("First"));
    for (const name of [wanted[0], wanted.at(-1)]) assert.ok(await same(main, name) && await same(desk, name), name);
    assert.equal(values(main).length, wanted.length);
    assert.equal(values(desk).length, wanted.length);
  }
});

test("a box killed as it writes an import leaves nothing of that file, and none of the import", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  const folder = () => { try { return fs.readdirSync(path.join(main.computer.home, "box/vault/copy-batches-v1")); } catch { return []; } };
  assert.equal((await brings(main, named("Whole", 400))).status, 200);
  await until(() => !folder().length, () => `the first is still under way: ${folder()}`, 60_000, 500);
  await main.process.stop();
  main = await starts(main.computer, { KUVO_TEST_DATABASE_STOP: "copy-batches-v1:draft:0" });
  await hear([main, desk]);
  await brings(main, named("Cut", 400)).catch(() => {});
  await main.process.exited;
  assert.ok(folder().some(name => name.startsWith(".kuvo-write-")), "it wasn't stopped within the write");
  main = await starts(main.computer);
  await hear([main, desk]);
  await until(() => !folder().length, () => `still there: ${folder()}`, 60_000, 500);
  await until(async () => JSON.stringify(await names(main)) === JSON.stringify(await names(desk)), "they differ", 60_000, 500);
  const there = await names(main);
  assert.deepEqual(there.toSorted(), named("Whole", 400).toSorted());
  assert.equal(values(main).length, there.length);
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

test("a computer that joins with hundreds of logins brings them all, renamed only where a name is taken, and one more kill changes nothing", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  const computers = [await fixture.computer("Studio"), await fixture.computer("Lab")];
  const mine = named("Mine", 300), theirs = [...named("Theirs", 300), "Mine 007"];
  for (const [n, computer] of computers.entries()) {
    const alone = await starts(computer), began = Date.now();
    assert.deepEqual((await brings(alone, n ? theirs : mine)).json.failed, []);
    t.diagnostic(`${n ? theirs.length : 300} logins on a computer alone after ${Date.now() - began} ms`);
    await alone.process.stop();
  }
  const rows = computers.map((computer, n) => seedPeerSetup(computer.home, fixture.relay.url, n + 1, 2));
  const { setup } = readSetup(path.join(computers[0].home, "run/link.json"));
  fixture.leases.seed({ id: setup.id, primary: rows[0].main.key, sign: rows[0].main.sign },
    { [rows[0].main.key]: rows[0].main.sign, [rows[0].member.key]: rows[0].member.sign }, 1);
  const began = Date.now();
  let all = await Promise.all(computers.map(computer => starts(computer)));
  await new Promise(done => setTimeout(done, 1500));
  all[1].process.child.kill("SIGKILL");
  await all[1].process.exited;
  all[1] = await starts(computers[1]);
  const wanted = [...mine, ...theirs.slice(0, 300), "Mine 007 (Lab)"];
  for (const each of all) await has(each, wanted, "not all of them", 90_000);
  t.diagnostic(`600 logins of two computers in one list after ${Date.now() - began} ms`);
  for (const each of all) {
    await until(() => !waiting(each) && values(each).length === wanted.length, () => `${values(each).length} passwords`, 60_000);
    for (const name of ["Mine 007", "Mine 299", "Theirs 000"]) assert.ok(await same(each, name), name);
  }
  assert.ok((await rights(all[0])).length === wanted.length);
  assert.deepEqual(await rights(all[0]), await rights(all[1]));
});

test("an import that waits is kept once, and is still there where the computer is in another setup by then", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "it never came");
  // The main has no relay, and its lease is over: its own import waits, in one file however often
  // it's tried.
  const back = [fixture.relay.disconnect(relayAddress(Buffer.from(readSetup(linkFile(main)).secret, "base64url"))), fixture.leases.disconnect(main.key)];
  await new Promise(done => setTimeout(done, LEASE + 5_000));
  const some = named("Main", 50);
  const said = (await brings(main, some)).json;
  assert.equal(said.failed.length, some.length, "it was signed without a lease");
  let most = 0;
  for (let n = 0; n < 16; n++) {
    most = Math.max(most, fs.readdirSync(path.join(main.computer.home, "box/vault/copy-batches-v1")).length);
    await new Promise(done => setTimeout(done, 1000));
  }
  assert.equal(most, 1, "files of one import");
  back.forEach(again => again());
  for (const each of [main, desk]) await has(each, ["First", ...some], "not all of them", 90_000);

  await main.process.stop();
  const many = named("Desk", 50);
  const { json } = await brings(desk, many);
  assert.match(json.failed[0].reason, /This computer keeps it/);
  assert.ok(waiting(desk));
  await desk.process.stop();
  const { main: row } = seedPeerSetup(desk.computer.home, fixture.relay.url, 1, 1, undefined, {}, () => {}, 9);
  fixture.leases.seed({ id: readSetup(linkFile(desk)).setup.id, primary: row.key, sign: row.sign }, { [row.key]: row.sign }, 1);
  desk = await starts(desk.computer);
  // (On a computer alone nothing says where an item is: they're all here.)
  await until(async () => JSON.stringify((await listed(desk)).map(item => item.name).sort()) === JSON.stringify(many), "the import is gone", 60_000, 500);
  assert.ok(await same(desk, many[7]));
  assert.ok(!waiting(desk));
});
