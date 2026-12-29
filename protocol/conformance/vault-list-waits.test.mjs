// An import and a password that wait for the main computer, and an import while the main changes.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, relayAddress, until } from "./adapter.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { readSetup } from "./setup-store.mjs";
import {
  app, VAULT, LONG, LEASE, bench, secret, linkFile, values, waiting, starts, joined, listed, same, add,
  brings, named, has, without, standing, takesOver, pending,
} from "./vault-list-fixture.mjs";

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
  for (let n = 0; n < 30; n++) {
    most = Math.max(most, fs.readdirSync(path.join(main.computer.home, "box/vault/copy-batches-v1")).length);
    // Sample the peak number of files across retries while the lease is unavailable.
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

test("a password that waits for a main with an older list isn't lost, whether that has the login or not", { timeout: 3 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk, spare] = await joined(fixture, 3);
  const change = (each, item, word) => each.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: item.changed, values: { password: secret(word) } }, app, 60_000);
  const is = async (each, item, word) => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(word) } }, app)).json?.same === true;
  const mail = await add(main, "Mail");
  for (const each of [desk, spare]) await has(each, ["Mail"], "it never came");
  await spare.process.stop();
  const changed = await change(main, mail, "second");
  assert.equal(changed.status, 200, changed.text);
  const shop = await add(main, "Shop");
  await has(desk, ["Mail", "Shop"], "it never came");
  await until(() => is(desk, mail, "second"), "the change never came", 60_000, 300);
  // The main goes, and both are changed on the one that has them as they were last.
  const held = await without(fixture, desk, main, /"kind":"propose"/);
  const now = (await listed(desk)).find(item => item.id === mail.id);
  for (const [item, word] of [[now, "third"], [shop, "Shop third"]]) assert.equal((await change(desk, item, word)).status, 503);
  assert.equal(pending(desk).length, 2);
  await main.process.stop();
  held.release();
  await desk.process.stop();
  spare = await starts(spare.computer);
  await takesOver(fixture, spare);
  await has(spare, ["Mail"], "it isn't the older list");
  desk = await starts(desk.computer);
  for (const each of [spare, desk]) {
    await has(each, ["Mail", "Shop"], "one is gone", 120_000);
    await until(() => is(each, mail, "third"), "the password that waited is lost", 90_000, 500);
    await until(() => is(each, shop, "Shop third"), "the password that waited for its login is lost", 90_000, 500);
  }
  await until(() => pending(desk).length === 0, "it still waits", 60_000);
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

test("a damaged Vault is set aside on one computer and its matching passwords reopen", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  let [studio, desk] = await joined(fixture);
  const one = studio.computer;
  await add(studio, "Mail");
  await add(studio, "Shop");
  await has(desk, ["Mail", "Shop"], "the signed list never came");
  await desk.process.stop();
  const removed = await studio.ask("DELETE", `kuvo/computers/${desk.key}`, { wipe: false }, { "x-kuvo-from": "mac" }, 60_000);
  assert.equal(removed.status, 200, removed.text);
  await studio.process.stop();
  const folder = path.join(one.home, "box/vault");
  const file = path.join(folder, "vault.db");
  damages(t, one);
  studio = await starts(one);
  const rebuild = confirm => studio.ask("POST", VAULT + "/rebuild", { confirm }, app);
  const preview = await rebuild(false);
  assert.equal(preview.status, 200, preview.text);
  assert.deepEqual(preview.json, { rebuilt: false, unavailable: 0 });
  assert.match((await damagedCard(studio)).actions[0].confirm.body, /rebuild your Vault\. All your items will be available\.$/);
  assert.equal(fs.readFileSync(file, "utf8"), "damaged fixture");
  const result = await rebuild(true);
  assert.equal(result.status, 200, result.text);
  assert.equal(result.json.unavailable, 0);
  assert.ok(await same(studio, "Mail"));
  assert.ok(await same(studio, "Shop"));
});

/** Damages a stopped computer's Vault. (Without what it left in its log: SQLite would write that into the file.) */
function damages(t, computer) {
  const file = path.join(computer.home, "box/vault/vault.db");
  for (const end of ["-wal", "-shm"]) {
    if (fs.existsSync(file + end)) t.diagnostic(`left ${end}: ${fs.statSync(file + end).size}`);
    fs.rmSync(file + end, { force: true });
  }
  fs.writeFileSync(file, "damaged fixture");
}

/** The card in the Vault page's place while its records are damaged, alone on it. */
async function damagedCard(each) {
  const page = await each.ask("GET", "kuvo/settings/vault", undefined, app, 60_000);
  assert.equal(page.status, 200, page.text);
  const rows = page.json.groups.flatMap(group => group.rows);
  assert.deepEqual(rows.map(row => row.id), ["vault-damaged"], page.text);
  return rows[0];
}

test("the main computer's damaged Vault says what comes back from the other computer, and it does once that is on", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "Mail");
  await add(main, "Shop");
  await has(desk, ["Mail", "Shop"], "the copies never came");
  await main.process.stop();
  damages(t, main.computer);
  main = await starts(main.computer);
  // An item added elsewhere names the computer whose Vault it is, and is refused.
  const added = await desk.ask("POST", VAULT + "/items", { kind: "login", name: "Bank", sites: ["example.test"], values: { password: secret("Bank") } }, app, 60_000);
  assert.ok(added.status >= 400, added.text);
  assert.match(added.json.message, /^The Vault on Studio is damaged, so nothing was changed\. .*open Kuvo on Studio/);
  const body = async () => (await damagedCard(main)).actions[0].confirm.body;
  await until(async () => /2 items come back from Lab\.$/.test(await body()), body, 60_000, 500);
  await desk.process.stop();
  await until(async () => /2 items come back once Lab is on\.$/.test(await body()), body, 90_000, 500);
  const card = await damagedCard(main);
  const answer = await main.ask("POST", "kuvo/settings/vault/vault-damaged/rebuild", { was: card.revision }, app, 60_000);
  assert.equal(answer.status, 200, answer.text);
  desk = await starts(desk.computer);
  await has(main, ["Mail", "Shop"], "the items did not come back");
  await until(async () => await same(main, "Mail") && await same(main, "Shop"), "the passwords did not come back", 90_000, 500);
  await add(main, "Bank");
  await has(desk, ["Bank", "Mail", "Shop"], "the rebuilt main could not save");
});

for (const mixed of new Set([undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN])) {
  const from = mixed ? path.basename(mixed) : "a current main";
  test(`a damaged Vault is set aside only on confirmation and shared copies return from ${from}`, { timeout: LONG }, async t => {
    const fixture = await bench(t);
    // A released main is already paired, so no public setup code service is involved.
    const peers = mixed ? { ...fixture, computer: name => fixture.computer(name, name === "Studio" ? boxBinary(mixed) : undefined) } : fixture;
    let [main, desk] = await joined(peers);
    const mail = await add(main, "Mail");
    await has(desk, ["Mail"], "the copy never came");
    const asked = await desk.ask("POST", VAULT + "/grants", { item: mail.id, who: { bot: "bot_fixture1" }, how: "ask" }, app, 60_000);
    assert.equal(asked.status, 200, asked.text);
    await desk.process.stop();
    const folder = path.join(desk.computer.home, "box/vault");
    const file = path.join(folder, "vault.db");
    const damage = Buffer.from("damaged fixture");
    damages(t, desk.computer);
    desk = await starts(desk.computer);
    const rebuild = confirm => desk.ask("POST", VAULT + "/rebuild", { confirm }, app);
    const preview = await rebuild(false);
    assert.equal(preview.status, 200, preview.text);
    assert.equal(preview.json.rebuilt, false);
    assert.ok(!fs.existsSync(path.join(folder, "damaged")));
    assert.deepEqual(fs.readFileSync(file), damage);
    const answer = await rebuild(true);
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(fs.readFileSync(path.join(folder, "damaged", "vault.db")), damage);
    await has(desk, ["Mail"], "the copy did not come back");
    assert.ok(await same(desk, "Mail"));
    assert.ok((await desk.ask("GET", VAULT + "/grants", undefined, app)).json.grants
      .some(row => row.item === mail.id && row.who.bot === "bot_fixture1" && row.how === "ask"));
    assert.equal((await rebuild(true)).status, 409);
    await add(desk, "Shop");
    await has(main, ["Mail", "Shop"], "the rebuilt computer could not save");
  });
}

for (const older of new Set([undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN])) {
  const from = older ? path.basename(older) : "a current computer";
  test(`a Vault permission in flight from ${from} belongs only to the password it was given for`, { timeout: LONG }, async t => {
    const fixture = await bench(t);
    const peers = older ? { ...fixture, computer: name => fixture.computer(name, name === "Lab" ? boxBinary(older) : undefined) } : fixture;
    const [main, desk] = await joined(peers);
    const login = await add(main, "Mail");
    await has(desk, ["Mail"], "the copy never came");
    const address = each => relayAddress(Buffer.from(readSetup(linkFile(each)).secret, "base64url"));
    const grant = () => desk.ask("POST", VAULT + "/grants", { item: login.id, who: { bot: "bot_fixture1" }, how: "own" }, app, 60_000);
    const allowed = async () => (await main.ask("GET", VAULT + "/grants", undefined, app)).json.grants
      .some(row => row.item === login.id && row.who.bot === "bot_fixture1");
    const held = [];
    const release = fixture.relay.intercept(address(desk), address(main), packet => { held.push(packet); return true; });
    const waiting = grant();
    const intents = path.join(desk.computer.home, "box/vault/grant-intents-v1");
    try {
      await until(() => held.length && fs.existsSync(intents) && fs.readdirSync(intents).some(name => name.length === 22), "the permission never waited");
      const changed = await main.ask("PATCH", VAULT + "/items/" + login.id,
        { expectedChanged: login.changed, values: { password: secret("Replacement") } }, app, 60_000);
      assert.equal(changed.status, 200, changed.text);
    } finally {
      release();
      for (const packet of held) fixture.relay.replay(packet);
    }
    const refused = await waiting;
    assert.equal(refused.status, 409, refused.text);
    if (older) assert.match(refused.json.message, /Lab.*update/);
    assert.ok(!await allowed());
    await until(async () => (await desk.ask("POST", VAULT + "/items/" + login.id + "/same",
      { values: { password: secret("Replacement") } }, app)).json?.same === true, "the new copy never came", 60_000);
    // An older sender has no revision to give for a changed item. It can
    // still grant an unchanged item. A current sender can grant either.
    const target = older ? await add(main, "Shop") : login;
    if (older) await has(desk, ["Mail", "Shop"], "the second login never came");
    const fresh = await desk.ask("POST", VAULT + "/grants", { item: target.id, who: { bot: "bot_fixture1" }, how: "own" }, app, 60_000);
    assert.equal(fresh.status, 200, fresh.text);
    assert.equal(await allowed(), !older);
  });
}
