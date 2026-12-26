// The Vault's list beside the setup document (`vaultList`), with real computers over the stand-in
// relay: what each has when rows are lost, the main goes, a box dies halfway or a beta's list moves.
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import { bench } from "./bench.mjs";
import { boxBinary, readJSON, relayAddress, until } from "./adapter.mjs";
import { hasWire, loadWire } from "./paired.mjs";
import { announcedAgents, seedPeerSetup } from "./peer-fixture.mjs";
import { foldRows, vaultFile, vaultRows } from "./vault-rows.mjs";

const app = { "x-kuvo-from": "app" };
const VAULT = "kuvo/vault";
const LONG = 240_000;
const secret = name => `vault-list-fixture-${name}-only-for-this-test`;
const linkFile = each => path.join(each.computer.home, "run/link.json");
const shared = each => readSetup(linkFile(each)).shared;
const values = each => fs.readdirSync(path.join(each.computer.home, "box/vault/values")).filter(name => /^v_[a-z0-9]{10}$/.test(name));

/** Whether an import isn't settled yet. */
const waiting = each => { try { return fs.readdirSync(path.join(each.computer.home, "box/vault/copy-batches-v1")).length > 0; } catch { return false; } };

/** Every file this computer has, and what its box said, never with a password as it's typed. */
function noPassword(each) {
  const files = fs.readdirSync(each.computer.home, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile());
  assert.ok(files.length > 10);
  for (const entry of files) {
    let bytes;
    try { bytes = fs.readFileSync(path.join(entry.parentPath, entry.name)); } catch { continue; } // (Gone meanwhile.)
    assert.ok(!bytes.includes("vault-list-fixture"), `a password in ${entry.name}`);
  }
  assert.ok(!each.process.log().includes("vault-list-fixture"), "a password in the log");
}

async function starts(computer, env) {
  const process = computer.start(undefined, env);
  const ask = computer.connect(await process.ready());
  return { computer, process, ask, key: (await ask("GET", "kuvo/setup")).json.you.key };
}

/** Computers already joined, the first of them the main. */
async function joined(fixture, count = 2) {
  const computers = [];
  let row;
  for (let n = 1; n <= count; n++) {
    const computer = await fixture.computer(["Studio", "Lab", "Spare", "Attic"][n - 1]);
    const seeded = seedPeerSetup(computer.home, fixture.relay.url, n, count);
    row ??= seeded;
    computers.push(computer);
  }
  const { setup } = readSetup(path.join(computers[0].home, "run/link.json"));
  const { rows } = row;
  fixture.leases.seed({ id: setup.id, primary: row.main.key, sign: row.main.sign }, Object.fromEntries(rows.map(each => [each.key, each.sign])), 1);
  const all = await Promise.all(computers.map(computer => starts(computer)));
  await hear(all);
  return all;
}

async function hear(all) {
  for (const each of all) for (const other of all) if (each !== other) {
    await until(async () => (await each.ask("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === other.key && row.reach === "connected" && row.features?.includes("vault.list")), "they didn't hear each other", 60_000);
  }
}

async function listed(each) {
  const answer = await each.ask("GET", VAULT, undefined, app, 60_000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.items;
}
async function paused(each) {
  const { items, state } = (await each.ask("GET", VAULT, undefined, app, 60_000)).json;
  return items.filter(item => state.pausedItems?.[item.id]).map(item => item.name).sort();
}
const names = async each => (await listed(each)).filter(item => item.availableHere).map(item => item.name).sort();
const same = async (each, name) => {
  const item = (await listed(each)).find(item => item.name === name);
  const answer = item && await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(name) } }, app);
  return answer?.json?.same === true;
};
async function add(each, name) {
  const answer = await each.ask("POST", `${VAULT}/items`, { kind: "login", name, sites: ["example.test"], values: { password: secret(name) } }, app, 60_000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.item;
}
/** Brings over a password manager's export: whether it was answered, and with what. */
async function brings(each, all) {
  const file = path.join(each.computer.home, "..", "export.json");
  fs.writeFileSync(file, JSON.stringify({ encrypted: false, items: all.map((name, id) => ({
    id: String(id), type: 1, name, login: { uris: [{ uri: `https://${name.toLowerCase().replaceAll(" ", "-")}.example.test/login` }], username: "sam@example.test", password: secret(name) },
  })) }));
  let read;
  await until(async () => (read = await each.ask("POST", `${VAULT}/import/read`, { path: file }, app, 60_000)).status !== 503, () => read.text, 60_000, 300);
  assert.equal(read.status, 200, read.text);
  return each.ask("POST", `${VAULT}/import/add`, { token: read.json.token, ids: read.json.items.map(item => item.id) }, app, 120_000);
}
const named = (what, count) => Array.from({ length: count }, (_, n) => `${what} ${String(n).padStart(3, "0")}`);
async function has(each, wanted, message, wait = 60_000) {
  let now = [];
  await until(async () => {
    // (Its rows may still be on their way: said so.)
    const answer = await each.ask("GET", VAULT, undefined, app, 60_000);
    if (answer.status === 503 && /still getting/.test(answer.json.message)) return false;
    now = await names(each);
    return wanted.every(name => now.includes(name)) && now.length === wanted.length;
  }, () => `${message}: ${now.length} of ${wanted.length}, without ${wanted.filter(name => !now.includes(name)).slice(0, 5)}, with ${now.filter(name => !wanted.includes(name)).slice(0, 5)}`, wait, 500);
}

/** Drops the list's rows on their way from one computer to another, until released. */
const withoutRows = (fixture, from, to) => without(fixture, from, to, /"kind":"list(Ahead|Rows)"/);

/** The same for any of the Vault's mail that's like this. `lets`: it's only counted. `silent`: what
 *  the computer says of itself waits too. `like` can be changed. */
async function without(fixture, from, to, like, { lets = false, silent = false } = {}) {
  const wire = await loadWire(from.computer.home, from.computer.env);
  const link = each => readSetup(linkFile(each));
  const address = each => relayAddress(Buffer.from(link(each).secret, "base64url"));
  const key = Buffer.from(link(to).key, "base64url"), sender = wire.publicOf(Buffer.from(link(from).key, "base64url"));
  const dropped = { count: 0, like }, held = [];
  const release = fixture.relay.intercept(address(from), address(to), packet => {
    const frame = wire.readFrame(packet.payload);
    if (frame?.kind !== wire.Frame.mail) return false;
    const { vaultCopies: mail, agents } = JSON.parse(wire.openOneWay(frame.body, key, sender).payload);
    if (silent && agents) return held.push(packet) > 0;
    if (!mail || !dropped.like?.test(Buffer.from(mail.data, "base64url").toString())) return false;
    dropped.count++;
    return !lets;
  });
  dropped.release = () => { release(); for (const packet of held) fixture.relay.replay(packet); };
  return dropped;
}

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

// A login added on Desk that the main took, though its rows never left the main, which then goes.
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
    await brought;
    const from = Date.now();
    const again = await starts(which.computer);
    if (which === main) main = again; else desk = again;
    await hear([main, desk]);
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

/** The role of a computer and the setup's leadership, as it knows them. */
const standing = async each => {
  const setup = (await each.ask("GET", "kuvo/setup")).json;
  return { role: setup.you.role, epoch: setup.setup?.epoch ?? setup.epoch };
};
async function takesOver(fixture, each) {
  fixture.leases.advance(400_000);
  await until(async () => (await standing(each)).role === "primary", "it never took over", 120_000, 1000);
}
const rights = async each => (await each.ask("GET", `${VAULT}/grants`, undefined, app)).json.grants
  .map(({ item, who, how }) => JSON.stringify([item, who, how])).sort();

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

const pending = each => { try { return fs.readdirSync(path.join(each.computer.home, "box/vault/copy-intents-v1")); } catch { return []; } };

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
  // The main now knows of a computer that's older than the Vault's shared changes.
  const typed = await main.ask("POST", `${VAULT}/items`, { kind: "login", name: "Typed", sites: ["other.example.test"], values: { password: secret("Other") } }, app);
  assert.equal(typed.status, 200, typed.text);
  await main.process.stop();
  const file = path.join(main.computer.home, "run/peer-agents.json");
  const heard = announcedAgents(main.computer.home), was = heard[desk.key];
  fs.writeFileSync(file, JSON.stringify({ ...heard, [desk.key]: { ...was, features: was.features.filter(name => name !== "vault.grants-default") } }));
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
  const fixture = await bench(t);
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

test("an import that waits is kept once, and is still there where the computer is in another setup by then", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
  let [main, desk] = await joined(fixture);
  await add(main, "First");
  await has(desk, ["First"], "it never came");
  // The main has no relay, and its lease is over: its own import waits, in one file however often
  // it's tried.
  const back = [fixture.relay.disconnect(relayAddress(Buffer.from(readSetup(linkFile(main)).secret, "base64url"))), fixture.leases.disconnect(main.key)];
  await new Promise(done => setTimeout(done, 65_000));
  const some = named("Main", 50);
  const said = (await brings(main, some)).json;
  assert.equal(said.failed.length, some.length, "it was signed without a lease");
  let most = 0;
  for (let n = 0; n < 30; n++) {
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

// Whatever the Vault holds, a change is its own row and what was signed (docs/architecture/relay-traffic.md).
/** What these sent so far. */
function counted(fixture, all) {
  const addresses = all.map(each => relayAddress(Buffer.from(readSetup(linkFile(each)).secret, "base64url")));
  return () => addresses.map(address => fixture.relay.carried(address))
    .reduce((sum, each) => ({ messages: sum.messages + each.frames, bytes: sum.bytes + each.bytes }), { messages: 0, bytes: 0 });
}

// What a backup of the whole computer gives back: its folder as it was.
function backup(each) {
  const at = `${each.computer.home}-backup`;
  fs.cpSync(each.computer.home, at, { recursive: true, preserveTimestamps: true });
  return () => {
    fs.rmSync(each.computer.home, { recursive: true, force: true });
    fs.renameSync(at, each.computer.home);
  };
}

for (const away of [false, true]) test(away
  ? "a main put back from a backup that went on alone still gets what it said before that, once the other computer is back"
  : "a main put back from a backup hears what it said since, and nothing of that is undone", { timeout: 3 * LONG }, async t => {
  const fixture = await bench(t);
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

test("with thousands of logins and a long history, a change sends its row and no more, and nothing goes at rest", { timeout: 2 * LONG }, async t => {
  const fixture = await bench(t);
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
