// The Vault's list beside the setup document (`vaultList`), with real computers over the stand-in
// relay: what they share, a beta's list, and a list that's old, damaged or too large.
// Imports, a main that goes and what waits have files of their own (`vault-list-*`), to run side by side.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, until } from "./adapter.mjs";
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";
import { foldRows, vaultFile, vaultRows } from "./vault-rows.mjs";
import {
  app, VAULT, LONG, MINUTE, bench, secret, linkFile, shared, values, noPassword, starts, joined, hear,
  listed, paused, same, add, brings, named, has, without, pending, counted,
} from "./vault-list-fixture.mjs";

test("computers share one list, a change is a row of it, and the setup document stays small", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  const [main, desk] = await joined(fixture);
  const [first, second] = [await add(main, "First"), await add(desk, "Second")];
  const many = named("Shop", 300);
  assert.deepEqual((await brings(desk, many)).json.failed, []);
  for (const each of [main, desk]) await has(each, ["First", "Second", ...many], "not all of them");
  assert.ok(await same(main, "Shop 123") && await same(desk, "First"));
  const link = shared(main);
  assert.ok(link.vaultList && !link.vaultCatalog, Object.keys(link));
  assert.ok(JSON.stringify(link.vaultList).length < 4_000);
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${second.id}`, undefined, app)).status, 200);
  await has(desk, ["First", ...many], "the removed one stayed");
  await until(() => !values(desk).includes(second.id), "its password stayed");
  assert.ok(values(desk).includes(first.id));
  [main, desk].forEach(noPassword);
});

test("a password file is the first thing two computers put in an empty Vault, whichever of them has it", { timeout: LONG }, async t => {
  for (const from of [0, 1]) {
    const all = await joined(await bench(t));
    for (const each of all) assert.deepEqual(await listed(each), []);
    const some = named("Shop", 20);
    assert.deepEqual((await brings(all[from], some)).json.failed, []);
    for (const each of all) await has(each, some, "not all of them");
    assert.ok(await same(all[1 - from], "Shop 007"));
  }
});

// Until every computer reads it, a beta's list is in the document. Then it's moved in one change.
test("a beta's list moves out of the setup document as it is, also where the box is killed over it", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let all = await joined(fixture);
  const many = ["By hand", ...named("Shop", 60)];
  await add(all[0], "By hand");
  await brings(all[0], many.slice(1));
  for (const each of all) await has(each, many, "not all of them");
  const stopped = (await listed(all[0])).find(item => item.name === "Shop 007");
  assert.equal((await all[0].ask("POST", `${VAULT}/pause`, { item: stopped.id, paused: true }, app)).status, 200);
  const grants = async each => (await each.ask("GET", `${VAULT}/grants`, undefined, app)).json.grants
    .map(({ item, who, how }) => JSON.stringify([item, who.bots, how])).sort();
  const before = await grants(all[0]);
  for (const each of all) await each.process.stop();
  // As the betas had it.
  const list = { items: vaultRows(all[0].computer.home, "items").map(({ localOriginal, ...item }) => item), grants: vaultRows(all[0].computer.home, "grants"), pausedItems: { [stopped.id]: "Paused by you." }, pauseVersions: { [`item:${stopped.id}`]: "p1" } };
  for (const each of all) {
    const link = readSetup(linkFile(each));
    delete link.shared.vaultList; delete link.setupReplica;
    link.shared.vaultCatalog = { sequence: 1, value: list };
    seedEarlierSetup(linkFile(each), link);
    fs.rmSync(path.join(each.computer.home, "box/vault/lists"), { recursive: true });
  }
  // All of it, or the word that it's still on its way (without the main, that can be until it's back).
  const whole = async each => {
    const answer = await each.ask("GET", VAULT, undefined, app, 60_000);
    if (answer.status === 503 && /still getting/.test(answer.json.message)) return false;
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.items.length, many.length, "never a part of it");
    return true;
  };
  // The main dies again and again at any point of it.
  for (let n = 0; n < 6; n++) {
    const each = await starts(all[0].computer);
    const other = await starts(all[1].computer);
    await new Promise(done => setTimeout(done, n * 700));
    each.process.child.kill("SIGKILL");
    await each.process.exited;
    await whole(other);
    await other.process.stop();
    assert.equal(values(each).length, many.length);
    assert.equal(values(other).length, many.length);
  }
  all = await Promise.all(all.map(each => starts(each.computer)));
  await until(async () => (await Promise.all(all.map(whole))).every(Boolean) && all.every(each => shared(each).vaultList && !shared(each).vaultCatalog), () => `the list never moved: ${all.map(each => Object.keys(shared(each)))}`, 90_000);
  for (const each of all) {
    await has(each, many, "not all of them after the move");
    assert.deepEqual(await grants(each), before);
    assert.deepEqual(await paused(each), ["Shop 007"]);
    assert.equal(values(each).length, many.length);
  }
  assert.ok(await same(all[1], "Shop 059"));
  await add(all[1], "After");
  await has(all[0], [...many, "After"], "a login after the move");
});

// Neither computer's list has two logins any more, and nothing says they were removed: what a
// computer that was away for too long finds, or one whose disk lost some of its list.
test("a login the list doesn't know stays, unused, until the person removes it or takes it back", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  let all = await joined(fixture);
  const known = await add(all[0], "Known"), [kept, gone] = [await add(all[0], "Kept"), await add(all[0], "Gone")];
  for (const each of all) await has(each, ["Gone", "Kept", "Known"], "not all of them");
  for (const each of all) await each.process.stop();
  for (const each of all) {
    const folder = path.join(each.computer.home, "box/vault/lists");
    const db = new DatabaseSync(path.join(folder, fs.readdirSync(folder).find(name => name.endsWith(".db"))));
    for (const { id } of [kept, gone]) assert.equal(db.prepare("DELETE FROM row WHERE id = ?").run(id).changes, 1);
    db.close();
  }
  all = await Promise.all(all.map(each => starts(each.computer)));
  await hear(all);
  const [main, desk] = all;
  for (const each of all) {
    await until(async () => (await paused(each)).join() === "Gone,Kept", "they aren't shown as paused", 60_000, 500);
    assert.deepEqual(values(each).sort(), [known.id, kept.id, gone.id].sort(), "no password goes");
  }
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${gone.id}`, undefined, app)).status, 200);
  // (Where the main still asks the others for what it lacks, it's done once it knows.)
  const resumed = await desk.ask("POST", `${VAULT}/pause`, { item: kept.id, paused: false }, app);
  t.diagnostic(`resumed: ${resumed.status} ${resumed.json.message ?? ""}`);
  assert.ok([200, 503].includes(resumed.status), resumed.text);
  for (const each of all) await until(async () => !(await paused(each)).includes("Kept") && await same(each, "Kept"), "it didn't come back", 60_000, 500);
  const grants = (await main.ask("GET", `${VAULT}/grants`, undefined, app)).json.grants;
  assert.ok(grants.some(grant => grant.item === known.id) && !grants.some(grant => grant.item === kept.id), "nobody may use it until the person says so");
  assert.ok(!values(main).includes(gone.id));
});

test("a login changed on two computers at once has one of the two passwords, the same everywhere, and removed wins over changed", { timeout: LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  const item = await add(main, "Shared");
  await has(desk, ["Shared"], "it never came");
  const change = (each, word) => each.ask("PATCH", `${VAULT}/items/${item.id}`, { expectedChanged: item.changed, values: { password: secret(word) } }, app, 60_000);
  const is = async (each, word) => (await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(word) } }, app)).json?.same === true;
  const answers = await Promise.all([change(main, "one"), change(desk, "two")]);
  assert.deepEqual(answers.map(answer => answer.status).sort(), [200, 409], answers.map(answer => answer.text).join());
  const [won, lost] = answers[0].status === 200 ? ["one", "two"] : ["two", "one"];
  for (const each of [main, desk]) {
    await until(() => is(each, won), "not the one that was taken", 60_000, 300);
    assert.ok(!await is(each, lost));
  }
  // Removed on the main while the other computer is away with it.
  await desk.process.stop();
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${item.id}`, undefined, app)).status, 200);
  await add(main, "Other");
  desk = await starts(desk.computer);
  await has(desk, ["Other"], "the removed one is still there", 60_000);
  await until(() => !values(desk).includes(item.id), "its password stayed");
  assert.notEqual((await change(desk, "three")).status, 200);
  await has(main, ["Other"], "it came back");
});

test("a removed computer gets no more of the list, and what it says of it counts for nothing", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk, spare] = await joined(fixture, 3);
  const before = named("Before", 30);
  await brings(main, before);
  for (const each of [main, desk, spare]) await has(each, before, "not all of them");
  await spare.process.stop();
  assert.equal((await main.ask("DELETE", `kuvo/computers/${spare.key}`, { wipe: false }, { "x-kuvo-from": "mac" }, 60_000)).status, 200);
  const after = named("After", 30);
  await brings(main, after);
  await has(desk, [...before, ...after], "not all of them");
  const first = (await listed(main)).find(item => item.name === before[0]);
  assert.equal((await main.ask("DELETE", `${VAULT}/items/${first.id}`, undefined, app)).status, 200);
  spare = await starts(spare.computer);
  // It still has its old key and list, and asks and offers with them.
  await spare.ask("POST", `${VAULT}/items`, { kind: "login", name: "Theirs", sites: ["example.test"], values: { password: secret("Theirs") } }, app, 60_000).catch(() => {});
  await new Promise(done => setTimeout(done, 20_000));
  const newer = (await listed(main)).filter(item => item.name.startsWith("After")).map(item => item.id);
  assert.ok(newer.length === 30 && !values(spare).some(id => newer.includes(id)), "a new password reached it");
  const its = fs.readdirSync(path.join(spare.computer.home, "box/vault/lists")).map(file => fs.readFileSync(path.join(spare.computer.home, "box/vault/lists", file)));
  assert.ok(its.every(file => !file.includes("After 0")), "no new name reached it");
  for (const each of [main, desk]) await has(each, [...before.slice(1), ...after], "it changed the others' list");
});

test("a list whose file is damaged comes back whole from another computer, and nothing of it stays once the computer leaves", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let all = await joined(fixture);
  const many = ["First", ...named("Shop", 40)];
  await add(all[0], "First");
  await brings(all[0], many.slice(1));
  for (const each of all) await has(each, many, "not all of them");
  const folder = each => path.join(each.computer.home, "box/vault/lists");
  // Each in turn, the main too.
  for (const n of [1, 0]) {
    await all[n].process.stop();
    for (const name of fs.readdirSync(folder(all[n]))) fs.rmSync(path.join(folder(all[n]), name));
    const [file] = fs.readdirSync(folder(all[1 - n])).filter(name => name.endsWith(".db"));
    fs.writeFileSync(path.join(folder(all[n]), file), "no database at all ".repeat(1000));
    all[n] = await starts(all[n].computer);
    await hear(all);
    await has(all[n], many, "it didn't come back", 90_000);
    assert.equal(values(all[n]).length, many.length);
  }
  await add(all[0], "Last");
  for (const each of all) {
    await has(each, [...many, "Last"], "a login after that");
    for (const name of fs.readdirSync(folder(each)).filter(name => !name.endsWith(".damaged"))) {
      assert.equal(fs.statSync(path.join(folder(each), name)).mode & 0o777, 0o600, name);
    }
  }
  // In a setup of its own it has a list of its own.
  const [old] = fs.readdirSync(folder(all[0])).filter(name => name.endsWith(".db"));
  const left = await all[0].ask("POST", `kuvo/computers/${all[1].key}/unlink`, {}, { "x-kuvo-from": "mac" }, 60_000);
  assert.ok([200, 202].includes(left.status), left.text);
  const stays = () => fs.readdirSync(folder(all[1])).filter(name => name.startsWith(old.slice(0, -3)));
  await until(() => stays().length === 0, () => `its list stayed: ${stays()}`, 60_000, 500);
});

test("a computer whose Vault database is damaged removes nothing on another, and has all of it once the file is back", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let all = await joined(fixture);
  const many = ["First", ...named("Shop", 12)];
  await add(all[0], "First");
  await brings(all[0], many.slice(1));
  for (const each of all) await has(each, many, "not all of them");
  for (const n of [1, 0]) {
    const other = all[1 - n], file = vaultFile(all[n].computer.home);
    await all[n].process.stop();
    foldRows(all[n].computer.home);
    const whole = fs.readFileSync(file), damaged = Buffer.from("no database at all ".repeat(1000));
    fs.writeFileSync(file, damaged);
    all[n] = await starts(all[n].computer);
    await hear(all);
    const { items, state } = (await all[n].ask("GET", VAULT, undefined, app, 60_000)).json;
    assert.ok(state.tampered && !items.some(item => item.availableHere), "it doesn't say what happened");
    // A change of the other's goes around while it's like this, and what it has stays as it is.
    const last = `After ${n}`;
    const added = await other.ask("POST", `${VAULT}/items`, { kind: "login", name: last, sites: ["example.test"], values: { password: secret(last) } }, app, 60_000);
    // (A damaged main takes nothing, and that's said.)
    assert.equal(added.status, n ? 200 : 409, added.text);
    if (n) many.push(last);
    for (let look = 0; look < 10; look++) {
      const now = (await listed(other)).map(item => item.name);
      assert.deepEqual(many.filter(name => name !== last && !now.includes(name)), [], "gone from the other");
      assert.ok(await same(other, "First"), "its password");
      await delay(1000);
    }
    assert.equal(values(other).length, many.length);
    assert.deepEqual(fs.readFileSync(file), damaged, "the damaged file isn't as it was");
    await all[n].process.stop();
    fs.writeFileSync(file, whole);
    all[n] = await starts(all[n].computer);
    await hear(all);
    if (!n) many.push((await add(other, last)).name);
    for (const each of all) {
      await has(each, many, "not all of them after that", 90_000);
      for (const name of ["First", last]) assert.ok(await same(each, name), `the password of ${name}`);
    }
  }
});

// With the released kuvo-box of a version that has no list beside the setup (0.8.0-beta.103).
test("a computer older than the list loses no login it adds or had, and doesn't send it on and on", {
  skip: !process.env.KUVO_TEST_BEFORE_LIST_BOX_BIN && "Give the released beta.103 box: KUVO_TEST_BEFORE_LIST_BOX_BIN", timeout: 3 * LONG,
}, async t => {
  const fixture = await bench(t, MINUTE);
  const older = boxBinary(process.env.KUVO_TEST_BEFORE_LIST_BOX_BIN);
  const [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "it never came");
  assert.ok(shared(main).vaultList);
  const { setup } = (await main.ask("GET", "kuvo/setup")).json;
  const joins = async (name, own) => {
    const computer = await fixture.computer(name, older);
    if (own) {
      const alone = await starts(computer);
      await add(alone, own);
      await alone.process.stop();
    }
    const invite = await main.ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => fixture.leases.leaseFor(setup), "the main never claimed its lease", 30_000);
    // (How it joined is another test’s: this version does that here.)
    const answer = await computer.join(invite.json.code, { joinWith: boxBinary() });
    assert.equal(answer.code, 0, answer.log);
    const each = await starts(computer);
    await until(async () => (await main.ask("GET", "kuvo/computers")).json?.computers?.some(row => row.key === each.key && row.reach === "connected" && row.features?.length), `${name} wasn't heard`, 60_000);
    return each;
  };
  const [spare, attic] = [await joins("Spare"), await joins("Attic", "Own")];
  const typed = await spare.ask("POST", `${VAULT}/items`, { kind: "login", name: "Typed", sites: ["example.test"], values: { password: secret("Typed") } }, app, 60_000);
  assert.equal(typed.status, 409, typed.text);
  assert.match(typed.json.message, /shows it once Kuvo updates/);
  await has(main, ["First", "Typed"], "it wasn't taken");
  assert.ok(await same(main, "Typed"));
  assert.equal(pending(spare).length, 0);
  const [once, now] = [await without(fixture, spare, main, /"kind":"propose"/, { lets: true }), await without(fixture, attic, main, /"kind":"propose"/, { lets: true })];
  await new Promise(done => setTimeout(done, 60_000));
  t.diagnostic(`sent in a minute: ${once.count} and ${now.count}`);
  assert.equal(once.count, 0, "the taken one is still sent");
  assert.ok(now.count <= 4, `its own was sent ${now.count} times`);
  assert.equal(values(attic).length + pending(attic).length > 0, true, "its own login went");
  once.release(); now.release();

  const updated = [];
  for (const each of [spare, attic]) {
    await each.process.stop();
    const process = each.computer.start(boxBinary());
    updated.push({ ...each, process, ask: each.computer.connect(await process.ready()) });
  }
  for (const each of [main, desk, ...updated]) {
    await has(each, ["First", "Own", "Typed"], "not all of them once it's updated", 120_000);
    for (const name of ["Own", "Typed"]) assert.ok(await same(each, name), name);
  }
});

// Whatever the Vault holds, a change is its own row and what was signed (docs/architecture/relay-traffic.md).
test("with thousands of logins and a long history, a change sends its row and no more, and nothing goes at rest", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t, MINUTE);
  const all = await joined(fixture), [main, other] = all;
  const carried = counted(fixture, all);
  /** What both sent for it, at most `messages` and `bytes`. */
  const within = async (what, messages, bytes, run) => {
    await new Promise(done => setTimeout(done, 6_000));
    const from = carried();
    const got = await run();
    await new Promise(done => setTimeout(done, 8_000));
    const now = carried(), said = { messages: now.messages - from.messages, bytes: now.bytes - from.bytes };
    t.diagnostic(`${what}: ${JSON.stringify(said)}`);
    assert.ok(said.messages <= messages && said.bytes <= bytes, `${what}: ${JSON.stringify(said)}, at most ${messages} and ${bytes}`);
    return got;
  };
  await add(main, "Before");
  await has(other, ["Before"], "the first never came");
  const logins = named("Shop", 3000);
  await within("import of 3,000", 200, 3_000 * 900, async () => {
    const answer = await brings(main, logins);
    assert.equal(answer.json.added?.length, logins.length, answer.text.slice(0, 300));
    await until(() => values(other).length === logins.length + 1, () => `${values(other).length} are there`, 180_000, 500);
  });
  const shops = (await listed(main)).filter(item => item.name.startsWith("Shop"));
  for (const item of shops.slice(0, 100)) assert.equal((await main.ask("DELETE", `${VAULT}/items/${item.id}`, undefined, app)).status, 200);
  await until(() => values(other).length === logins.length - 99, "the removals never came", 60_000, 500);

  await within("at rest", 6, 2_000, () => {});
  const item = await within("one added on the main", 10, 6_000, () => add(main, "One more"));
  await within("one added on the other", 10, 6_000, () => add(other, "And another"));
  await within("one permission", 8, 4_000, async () => {
    const answer = await main.ask("POST", `${VAULT}/grants`, { item: item.id, who: { bots: true }, how: "ask" }, app);
    assert.equal(answer.status, 200, answer.text);
  });
  await within("one removed", 8, 4_000, async () => assert.equal((await main.ask("DELETE", `${VAULT}/items/${item.id}`, undefined, app)).status, 200));
});
