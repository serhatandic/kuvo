// Real joined residents with disposable system-key stand-ins. The signed
// setup catalogue carries metadata; each resident keeps its own sealed values.
import assert from "node:assert/strict";
import fs from "node:fs";
import { generateKeyPairSync } from "node:crypto";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, relayAddress, until } from "./adapter.mjs";
import { hasWire, loadWire, relayDesktop } from "./paired.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { readSetup } from "./setup-store.mjs";
import { changeGrants } from "./vault-rows.mjs";

const VAULT = "kuvo/vault";
const header = { "x-kuvo-from": "app" };
const itemPath = (computer, id) => path.join(computer.home, "box/vault/values", id);
const secret = name => `vault-copy-fixture-${name}-only-for-this-test`;
const item = (name, value, onlyHere = false) => ({
  kind: "login", name, sites: ["example.test"], values: { password: value }, onlyHere,
});

async function add(ask, name, value, onlyHere = false) {
  const answer = await ask("POST", VAULT + "/items", item(name, value, onlyHere), header);
  assert.equal(answer.status, 200, answer.text ?? answer.json?.message);
  return answer.json.item;
}
async function listed(ask) {
  const answer = await ask("GET", VAULT, undefined, header);
  assert.equal(answer.status, 200, answer.text ?? answer.json?.message);
  return answer.json.items;
}
async function same(ask, id, value) {
  const answer = await ask("POST", `${VAULT}/items/${id}/same`, { values: { password: value } }, header);
  return answer.status === 200 && answer.json.same === true;
}
// Deliver the new member's catalogue vote and private item proposal before its
// feature announcement. Leave every other part of the actual join in place.
async function holdAnnouncement(relay, main, other) {
  const wire = await loadWire(main.home, main.env);
  const link = computer => JSON.parse(fs.readFileSync(path.join(computer.home, "run/link.json")));
  const source = link(other), destination = link(main), bytes = text => Buffer.from(text, "base64url");
  const [from, to] = [source, destination].map(link => relayAddress(bytes(link.secret)));
  const held = [];
  let arrivals = 0, last;
  // (The relay keeps the order, and the main refuses mail with a lower number than it heard: all of it
  // is numbered in the order it's let through, never above what the member itself has used.)
  const pass = mail => {
    last = last === undefined ? mail.n : last + 1;
    const { message } = wire.sealOneWay(Buffer.from(JSON.stringify({ ...mail, n: last })), bytes(source.key), wire.publicOf(bytes(destination.key)));
    relay.replay({ from, to, payload: wire.frame(wire.Frame.mail, 0, message) });
  };
  const release = relay.intercept(from, to, packet => {
    const frame = wire.readFrame(packet.payload);
    if (frame?.kind !== wire.Frame.mail) return false;
    const mail = JSON.parse(wire.openOneWay(frame.body, bytes(destination.key), wire.publicOf(bytes(source.key))).payload);
    if (mail.n === undefined) return false;
    if (mail.vaultCopies) arrivals++;
    if (mail.agents) held.push(mail);
    else pass(mail);
    return true;
  });
  return async () => {
    await until(() => arrivals >= 2 && held.length, "The member never sent its first Vault mail.");
    release();
    held.forEach(pass);
  };
}

async function connect(t, bench, main, primary, name, old, { mainHears = true, lateAnnouncement = false } = {}) {
  const other = await bench.computer(name);
  if (old) {
    const process = other.start();
    const ask = other.connect(await process.ready());
    for (const entry of [].concat(old)) await add(ask, entry.name, entry.value, entry.onlyHere);
    await process.stop();
  }
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  const current = (await primary("GET", "kuvo/setup")).json;
  await until(() => bench.leases.leaseFor(current.setup), "main never claimed its lease", 30000);
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const announce = lateAnnouncement && hasWire() ? await holdAnnouncement(bench.relay, main, other) : null;
  const process = other.start();
  const ask = other.connect(await process.ready());
  await announce?.();
  const key = (await ask("GET", "kuvo/setup")).json.you.key;
  // (A main older than beta.61 reads at most 300 feature names, fewer than a box announces now, so
  // it never hears a member's: there only the member's hearing is waited for.)
  for (const [from, to] of mainHears ? [[primary, key], [ask, main.key]] : [[ask, main.key]]) {
    await until(async () => (await from("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === to && row.reach === "connected" && row.features?.includes("vault.copies")),
      `${name} did not hear the setup's vault capability`, 30000);
  }
  return { other, process, ask, key };
}

test("an add during first sync succeeds once and both computers keep all items", { timeout: 90000 }, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const primary = main.connect(await main.start().ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  const before = await add(primary, "Before", secret("before"));
  const second = await add(primary, "Second", secret("second"));
  const member = await connect(t, fixture, main, primary, "Desk");
  const during = await add(member.ask, "During", secret("during"));
  const after = await add(primary, "After", secret("after"));
  const expected = [before, second, during, after].map(item => item.id).sort();
  for (const ask of [primary, member.ask]) {
    await until(async () => (await listed(ask)).filter(item => item.availableHere).length === expected.length,
      "all four items should be available", 45000);
    assert.deepEqual((await listed(ask)).map(item => item.id).sort(), expected);
    for (const [entry, label] of [[before, "before"], [second, "second"], [during, "during"], [after, "after"]]) {
      assert.ok(await same(ask, entry.id, secret(label)));
    }
  }
});

test("the person can still pause, from either computer, where the main's permissions were changed from outside", { timeout: 90000 }, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const primary = main.connect(await main.start().ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  const shared = await add(primary, "Shared", secret("shared"));
  const other = await add(primary, "Other", secret("other"));
  const member = await connect(t, fixture, main, primary, "Desk");
  await until(async () => (await same(member.ask, shared.id, secret("shared"))) && (await same(member.ask, other.id, secret("other"))), "the copies never came", 30000);
  const state = async ask => (await ask("GET", VAULT, undefined, header)).json.state;
  changeGrants(main.home);
  assert.equal((await state(primary)).tampered, true);
  for (const [ask, target, is] of [
    [member.ask, { item: shared.id }, state => state.pausedItems?.[shared.id]],
    [primary, { item: other.id }, state => state.pausedItems?.[other.id]],
    [primary, { bot: "bot_one" }, state => state.pausedBots?.bot_one],
    [member.ask, {}, state => state.paused],
  ]) {
    const paused = await ask("POST", VAULT + "/pause", { ...target, paused: true }, header);
    assert.equal(paused.status, 200, `${JSON.stringify(target)}: ${paused.text}`);
    for (const each of [primary, member.ask]) await until(async () => is(await state(each)), `${JSON.stringify(target)} isn't paused on both`, 30000);
  }
  assert.equal((await state(primary)).tampered, true);
});

test("a joining computer checks new names against the main's older items before saving", { timeout: 90000 }, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const primary = main.connect(await main.start().ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  const first = await add(primary, "First", secret("first"));
  const existing = await add(primary, "Existing", secret("original"));
  const member = await connect(t, fixture, main, primary, "Desk",
    { name: "Desk item", value: secret("private"), onlyHere: true }, { lateAnnouncement: true });
  const conflict = await member.ask("POST", VAULT + "/items", item("Existing", secret("other")), header);
  assert.equal(conflict.status, 409);
  const local = await listed(member.ask);
  assert.equal(local.length, 3);
  const kept = local.find(entry => entry.name === "Desk item");
  assert.equal(kept.onlyOnComputer, member.key);
  assert.ok(await same(member.ask, kept.id, secret("private")));
  assert.deepEqual((await listed(primary)).map(entry => entry.id).sort(), [first.id, existing.id, kept.id].sort());
  assert.ok(await same(primary, existing.id, secret("original")));
  assert.ok(!fs.existsSync(itemPath(main, kept.id)));
});

test("an edit forwarded to the only computer keeping a value is conditional there too", {timeout:90000}, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const primary = main.connect(await main.start().ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  const original = await add(primary, "Main item", secret("main"));
  const holder = await connect(t, fixture, main, primary, "devbox");
  await until(() => same(holder.ask, original.id, secret("main")), "the vault was not ready", 30000);
  const kept = await add(holder.ask, "Local", secret("initial"), true);
  const route = `${VAULT}/items/${kept.id}`;
  const patch = (expectedChanged, label) => primary("PATCH", route, {
    expectedChanged, values: {password: secret(label)},
  }, header);
  const saved = await patch(kept.changed, "first");
  assert.equal(saved.status, 200);
  const stale = await patch(kept.changed, "second");
  assert.equal(stale.status, 409);
  assert.ok(stale.json.message === "It changed since you read it.");
  assert.ok(await same(holder.ask, kept.id, secret("first")));
  assert.ok(!fs.existsSync(itemPath(main, kept.id)));
});

test("a permission taken back and a password changed since stay so when the relay delivers the earlier messages again", { timeout: 120000 }, async t => {
  const fixture = await bench(t), { relay } = fixture;
  const main = await fixture.computer("Main");
  let run = main.start(), primary = main.connect(await run.ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  const shared = await add(primary, "Shared", secret("shared"));
  const kept = await add(primary, "Kept here", secret("first"), true);
  const desk = await connect(t, fixture, main, primary, "Desk");
  await until(async () => (await listed(desk.ask)).some(entry => entry.id === shared.id), "Desk never heard of the item", 30000);
  const address = computer => relayAddress(Buffer.from(JSON.parse(fs.readFileSync(path.join(computer.home, "run/link.json"))).secret, "base64url"));
  const said = [];
  const release = relay.intercept(address(desk.other), address(main), packet => { said.push(packet); return false; });

  const allow = async (ask, bot, how) => {
    const answer = await ask("POST", VAULT + "/grants", { item: shared.id, who: { bot }, how }, header);
    assert.equal(answer.status, 200, answer.text);
  };
  const allowed = async (ask, bot) => (await ask("GET", VAULT + "/grants", undefined, header)).json.grants.some(grant => grant.item === shared.id && grant.who.bot === bot);
  await allow(desk.ask, "bot_fixture1", "own");
  await until(() => allowed(primary, "bot_fixture1"), "the permission never came to the main", 30000);
  const change = async (ask, label) => {
    const { changed } = (await listed(ask)).find(entry => entry.id === kept.id);
    const answer = await ask("PATCH", `${VAULT}/items/${kept.id}`, { expectedChanged: changed, values: { password: secret(label) } }, header);
    assert.equal(answer.status, 200, answer.text);
  };
  await change(desk.ask, "second");
  assert.ok(await same(primary, kept.id, secret("second")));
  release();

  await allow(primary, "bot_fixture1", null);
  await change(primary, "first");
  for (const [n, when] of ["at once", "after the main started again"].entries()) {
    if (n) {
      await run.stop();
      run = main.start(); primary = main.connect(await run.ready());
      await until(async () => (await primary("GET", "kuvo/computers")).json?.computers?.some(row => row.key === desk.key && row.reach === "connected"), "the main never heard Desk again", 30000);
    }
    for (const packet of said) relay.replay(packet);
    // What Desk says after them came in, so they were read before it.
    const next = `bot_fixture${n + 2}`;
    await allow(desk.ask, next, "own");
    await until(() => allowed(primary, next), "a new permission never came to the main", 30000);
    assert.ok(!await allowed(primary, "bot_fixture1"), `${when}: the permission taken back is there again`);
    assert.ok(await same(primary, kept.id, secret("first")), `${when}: the password changed since is there again`);
  }
});

test("joined computers keep independent sealed copies, local-only items stay put, and new or returning computers catch up", {
  skip: !hasWire(), timeout: 180000,
}, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const process = main.start();
  const primary = main.connect(await process.ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  main.key = setup.you.key;

  // Both separate older vaults have a different sign-in called the same thing.
  const oldMain = await add(primary, "GitHub", secret("main-old"));
  const b = await connect(t, fixture, main, primary, "devbox", [
    { name: "GitHub", value: secret("dev-old"), onlyHere: false },
    { name: "Older local", value: secret("old-private"), onlyHere: true },
  ]);
  const renamed = await until(async () => {
    const item = (await listed(primary)).find(item => item.name === "GitHub (devbox)");
    return item && await same(primary, item.id, secret("dev-old")) ? item : false;
  }, "the older devbox value was not preserved and renamed", 30000);
  assert.ok(await same(primary, oldMain.id, secret("main-old")));
  await until(async () => await same(b.ask, oldMain.id, secret("main-old"))
    && await same(b.ask, renamed.id, secret("dev-old")), "the renamed and primary values didn't arrive on devbox", 30000);
  const olderPrivate = await until(async () => {
    const item = (await listed(primary)).find(item => item.name === "Older local" && item.onlyOnComputer === b.key);
    return item && await same(b.ask, item.id, secret("old-private")) ? item : false;
  }, "the older local-only item was not brought into the list", 30000);
  assert.equal(olderPrivate.availableHere, false);
  assert.equal(fs.existsSync(itemPath(main, olderPrivate.id)), false);
  const activity = await b.ask("GET", VAULT + "/activity", undefined, header);
  assert.ok(activity.json.entries.some(entry => entry.what === "changed" && entry.item === renamed.id
    && entry.itemName === "GitHub (devbox)"), "the imported rename has an activity row");

  // Use the current paired desktop route on the member, not legacy unlock keys.
  const desktop = await relayDesktop(t, fixture.relay, b.other, b.ask, Buffer.alloc(32, 71), 431, "Vault desktop", { pairOn: primary });
  const shared = await add(desktop.ask, "Copied login", secret("shared"));
  const privateItem = await add(desktop.ask, "Local login", secret("dev-only"), true);
  assert.equal(privateItem.onlyOnComputer, b.key);
  const grant = await desktop.ask("POST", VAULT + "/grants", { item: shared.id, who: { project: "/fixture-project" }, how: "ask" });
  assert.equal(grant.status, 200, grant.json?.message);
  await until(async () => (await primary("GET", VAULT + "/grants", undefined, header)).json.grants.some(entry =>
    entry.item === shared.id && entry.how === "ask" && entry.computer === b.key), "project grant was not kept by main", 30000);
  // Who may use a new item is set with it, in one step (#5655, #5656): each choice with its own Asks
  // First, a project's on the computer that added it; [] is nobody on every computer, never My Bots first.
  const grantsOf = async (ask, id) => (await ask("GET", VAULT + "/grants", undefined, header)).json.grants.filter(entry => entry.item === id);
  const chosen = await desktop.ask("POST", VAULT + "/items", { kind: "key", name: "Chosen key", values: { value: secret("chosen") },
    who: [{ project: "/fixture-project", how: "ask" }, { bot: "bot_fixture1" }] });
  assert.equal(chosen.status, 200, chosen.text);
  const kept = await until(async () => {
    const grants = await grantsOf(primary, chosen.json.item.id);
    return grants.length ? grants : false;
  }, "the chosen item never reached main", 30000);
  assert.equal(kept.length, 2, JSON.stringify(kept));
  assert.ok(kept.some(entry => entry.who.project === "/fixture-project" && entry.how === "ask" && entry.computer === b.key), JSON.stringify(kept));
  assert.ok(kept.some(entry => entry.who.bot === "bot_fixture1" && entry.how === "own" && !entry.computer), JSON.stringify(kept));
  const nobody = await desktop.ask("POST", VAULT + "/items", { kind: "note", name: "Nobody's note", values: { text: secret("nobody") }, who: [] });
  assert.equal(nobody.status, 200, nobody.text);
  for (const ask of [primary, b.ask]) {
    await until(async () => (await listed(ask)).some(entry => entry.id === nobody.json.item.id), "the note never arrived", 30000);
    assert.deepEqual(await grantsOf(ask, nobody.json.item.id), [], "a note nobody may use is open to no one");
  }
  assert.ok((await b.ask("GET", VAULT + "/grants", undefined, header)).json.grants.some(entry =>
    entry.item === shared.id && entry.how === "ask" && entry.computer === b.key && entry.who.computerName === "devbox"));

  await until(async () => await same(primary, shared.id, secret("shared")), "main did not keep forwarded shared value", 30000);
  assert.ok(await same(b.ask, shared.id, secret("shared")));
  assert.ok(await same(b.ask, privateItem.id, secret("dev-only")));

  // A value is shown only by the app on the computer that keeps it (#5588): devbox never sends
  // one over the relay, even to your own paired app. Between computers it goes only as the sealed
  // copy each keeps, so the app shows a shared item from its own computer's copy.
  for (const id of [shared.id, privateItem.id]) {
    const overRelay = await desktop.ask("GET", `${VAULT}/items/${id}/values`);
    assert.equal(overRelay.status, 403);
    assert.equal(overRelay.json.message, "Saved values never leave the computer that keeps them, so this one can’t be shown here.");
  }
  assert.equal((await b.ask("GET", `${VAULT}/items/${shared.id}/values`, undefined, header)).json.values.password, secret("shared"));
  assert.equal((await primary("GET", `${VAULT}/items/${shared.id}/values`, undefined, header)).json.values.password, secret("shared"));
  const remoteRows = (await desktop.ask("GET", "kuvo/settings/vault")).json.groups.flatMap(g=>g.rows.flatMap(r=>r.items??[r]));
  const passwordOn = row => row.actions.find(a=>a.id==="edit").form.fields.find(f=>f.id==="password");
  assert.deepEqual(passwordOn(remoteRows.find(r=>r.id===`item-${shared.id}`)).shows,
    { route: `kuvo/vault/items/${shared.id}/values`, field: "password", reason: "show the password for Copied login", local: true },
    "read from the app's own computer");
  const devOnly = passwordOn(remoteRows.find(r=>r.id===`item-${privateItem.id}`));
  assert.equal(devOnly.shows, undefined);
  assert.equal(devOnly.line, "Kept only on devbox, so it can’t be shown here.");
  const devPage = (await b.ask("GET", "kuvo/settings/vault", undefined, header)).json.groups.flatMap(g=>g.rows.flatMap(r=>r.items??[r]));
  assert.deepEqual(passwordOn(devPage.find(r=>r.id===`item-${privateItem.id}`)).shows,
    { route: `kuvo/vault/items/${privateItem.id}/values`, field: "password", reason: "show the password for Local login" }, "its own app reads it there");

  const privateRow = (await listed(primary)).find(item => item.id === privateItem.id);
  assert.equal(privateRow.onlyOnComputer, b.key);
  assert.equal(privateRow.availableHere, false);
  assert.equal(privateRow.onlyOnComputerName, "devbox");
  assert.equal(privateRow.onlyOnComputerAway, false);
  const page = (await primary("GET","kuvo/settings/vault",undefined,header)).json;
  const pageRows = page.groups.flatMap(g=>g.rows.flatMap(r=>r.items??[r]));
  const localRow = pageRows.find(r=>r.id===`item-${privateItem.id}`);
  assert.match(localRow.line,/devbox holds this item/);
  assert.doesNotMatch(localRow.line,/there/);
  // It's edited and deleted from here, by devbox (#5646); who can use it is still set there.
  assert.deepEqual(localRow.actions.filter(a=>a.can).map(a=>a.id),["who"]);
  const editForm=localRow.actions.find(a=>a.id==="edit").form;
  assert.ok(!editForm.fields.some(f=>f.id==="onlyHere"||f.shows||f.checkSecret),"nothing here shows, compares or moves its value");
  assert.equal(editForm.fields.find(f=>f.id==="password").line, "Kept only on devbox, so it can’t be shown here.");
  const edited=await primary("POST",`kuvo/settings/vault/${localRow.id}/edit`,{was:editForm.revision,values:{name:"Local login",site:"example.test",username:"",password:secret("dev-new")}},header);
  assert.equal(edited.status,200,edited.text);
  assert.ok(await same(b.ask, privateItem.id, secret("dev-new")),"devbox keeps the new value");
  assert.equal(fs.existsSync(itemPath(main, privateItem.id)), false, "main never keeps it");
  assert.equal((await listed(primary)).find(item => item.id === privateItem.id).onlyOnComputer, b.key);
  // Nothing asked from here makes devbox share it.
  const shared_=await primary("PATCH",`${VAULT}/items/${privateItem.id}`,{onlyHere:false},header);
  assert.equal(shared_.status,400,shared_.text);
  assert.equal(fs.existsSync(itemPath(main, privateItem.id)), false);
  assert.equal((await listed(primary)).find(item => item.id === privateItem.id).onlyOnComputer, b.key);
  // Deleted from here, by devbox: gone from the list and from devbox's vault.
  const spare=await add(desktop.ask, "Spare local", secret("spare-only"), true);
  await until(async () => (await listed(primary)).some(item=>item.id===spare.id), "the spare item never reached main's list", 30000);
  const removed=await primary("DELETE",`${VAULT}/items/${spare.id}?holder=1`,undefined,header);
  assert.equal(removed.status,200,removed.text);
  await until(async () => !(await listed(primary)).some(item=>item.id===spare.id) && !fs.existsSync(itemPath(b.other, spare.id)),
    "the spare item stayed after devbox deleted it", 30000);
  const projectRow = pageRows.find(r=>r.id===`item-${shared.id}`).actions.find(a=>a.id==="who").form.fields.find(f=>f.id.startsWith("remote-project-"));
  assert.match(projectRow.line,/fixture-project · devbox/);
  assert.match(projectRow.can.why,/devbox/);
  // An identically named local project is a different permission. A forged
  // change to a disabled remote row cannot change the other computer's grant.
  const localGrant = await primary("POST",VAULT+"/grants",{item:shared.id,who:{project:"/fixture-project"},how:"own"},header);
  assert.equal(localGrant.status,200,localGrant.text);
  const confirmed={...header,"x-kuvo-confirms-you":"1"};
  const whoPage=(await primary("GET","kuvo/settings/vault",undefined,confirmed)).json;
  const sharedRow=whoPage.groups.flatMap(g=>g.rows.flatMap(r=>r.items??[r])).find(r=>r.id===`item-${shared.id}`);
  const form=sharedRow.actions.find(a=>a.id==="who").form;
  const localField=form.fields.find(f=>f.id==="project-/fixture-project");
  const remoteField=form.fields.find(f=>f.id.startsWith("remote-project-"));
  assert.equal(localField.value,"own");
  assert.equal(remoteField.value,"ask");
  const changed=await primary("POST",`kuvo/settings/vault/${sharedRow.id}/who`,{was:form.revision,values:{[localField.id]:"ask",[remoteField.id]:"no"}},confirmed);
  assert.equal(changed.status,200,changed.text);
  const keptGrants=(await primary("GET",VAULT+"/grants",undefined,header)).json.grants.filter(g=>g.item===shared.id && g.who.project==="/fixture-project");
  assert.ok(keptGrants.some(g=>g.computer===main.key&&g.how==="ask"));
  assert.ok(keptGrants.some(g=>g.computer===b.key&&g.how==="ask"));

  assert.equal((await primary("GET", `${VAULT}/items/${privateItem.id}/values`, undefined, header)).status, 404);
  assert.equal(fs.existsSync(itemPath(main, privateItem.id)), false);
  assert.ok(fs.existsSync(itemPath(b.other, privateItem.id)));
  assert.notDeepEqual(fs.readFileSync(path.join(main.home, "box/vault/test-system-key")),
    fs.readFileSync(path.join(b.other.home, "box/vault/test-system-key")), "each computer has its own system-key stand-in");
  assert.notDeepEqual(fs.readFileSync(itemPath(main, shared.id)), fs.readFileSync(itemPath(b.other, shared.id)), "each computer seals its own copy");
  for (const computer of [main, b.other]) {
    const link = JSON.stringify(readSetup(path.join(computer.home, "run/link.json")));
    assert.ok(!link.includes(secret("shared")) && !link.includes(secret("dev-only")), "setup catalogue contains no values");
  }

  // SSH keys use the same per-computer sealed copy rule. The fixture key
  // is generated in memory and compared on each authorized client route.
  const pasted = generateKeyPairSync("ed25519").privateKey.export({type:"pkcs8",format:"pem"});
  const sharedKey = await desktop.ask("POST", VAULT+"/items", {kind:"key",name:"Shared SSH",values:{private_key:pasted}});
  assert.equal(sharedKey.status,200,sharedKey.text);
  const keyId=sharedKey.json.item.id;
  const localKey = await desktop.ask("POST", VAULT+"/items", {kind:"key",name:"Local SSH",generate:"ed25519",onlyHere:true});
  assert.equal(localKey.status,200,localKey.text);
  const keyPrivate=localKey.json.item.id;
  const matchesKey=async ask=>(await ask("POST",VAULT+"/items/"+keyId+"/same",{values:{private_key:pasted}},header)).json?.same===true;
  await until(()=>matchesKey(primary),"the SSH private key did not arrive on main",30000);
  assert.ok(await matchesKey(b.ask));
  assert.equal(fs.existsSync(itemPath(main,keyPrivate)),false);
  assert.notDeepEqual(fs.readFileSync(itemPath(main,keyId)),fs.readFileSync(itemPath(b.other,keyId)));
  assert.ok((await primary("GET",VAULT+"/grants",undefined,header)).json.grants.some(grant=>grant.item===keyId&&grant.who.bots===true&&grant.how==="own"));

  // C is admitted after the items exist. It receives the shared copy, not the
  // secret kept solely on devbox.
  const c = await connect(t, fixture, main, primary, "Later");
  await until(async () => await same(c.ask, shared.id, secret("shared")), "a later computer never got the shared copy", 30000);
  assert.equal((await listed(c.ask)).find(item => item.id === privateItem.id).availableHere, false);
  assert.equal(fs.existsSync(itemPath(c.other, privateItem.id)), false);
  assert.equal(fs.existsSync(itemPath(c.other, olderPrivate.id)), false);
  await until(()=>matchesKey(c.ask),"the later computer never got the SSH key",30000);
  assert.equal(fs.existsSync(itemPath(c.other,keyPrivate)),false);

  // The still-running main removes both entries while devbox is away.
  // A returning computer must not keep a usable stale copy, and the physical
  // sealed files retire. Keep the main running so its lease remains current.
  // Ensure the holder's metadata is here before exercising the offline page.
  await until(async () => (await listed(primary)).find(item=>item.id===keyPrivate),
    "the local key was not in the main catalogue",30000);
  await b.process.stop();
  // Losing the relay makes all remote holders unavailable immediately. This
  // avoids waiting for the real peer-standing grace period on a stopped box.
  const mainAddress=relayAddress(Buffer.from(JSON.parse(fs.readFileSync(path.join(main.home,"run/link.json"),"utf8")).secret,"base64url"));
  const reconnect=fixture.relay.disconnect(mainAddress);
  try {
    await until(async () => (await listed(primary)).find(item=>item.id===keyPrivate)?.onlyOnComputerAway===true,
      "the key holding computer was not marked away",30000);
    const awayPage=(await primary("GET","kuvo/settings/vault",undefined,header)).json;
    const awayRow=awayPage.groups.flatMap(g=>g.rows.flatMap(r=>r.items??[r])).find(r=>r.id===`item-${keyPrivate}`);
    const copy=awayRow.actions.find(a=>a.id==="copy-public-key");
    assert.equal(copy.copies,localKey.json.item.sshPublicKey);
    assert.equal(copy.can,undefined);
    assert.doesNotMatch(awayRow.line,/away/);
    assert.ok(awayRow.actions.filter(a=>a.id!==copy.id).every(a=>a.can?.why.includes("devbox is away")));
    // Asked of devbox while it isn't answering: said so, and nothing is removed.
    const refused=await primary("DELETE",`${VAULT}/items/${privateItem.id}?holder=1`,undefined,header);
    assert.equal(refused.status,503,refused.text);
    assert.match(refused.json.message,/^devbox isn’t answering, so nothing was changed\./);
    assert.ok((await listed(primary)).some(item=>item.id===privateItem.id),"still listed");
  } finally {
    reconnect();
  }
  await until(()=>fixture.relay.has(mainAddress),"the main did not reconnect",30000);
  for (const id of [shared.id, privateItem.id]) {
    const answer = await primary("DELETE", `${VAULT}/items/${id}`, undefined, header);
    assert.equal(answer.status, 200, answer.text);
  }
  const returning = b.other.start();
  const returned = b.other.connect(await returning.ready());
  await until(async () => !(await listed(returned)).some(item => [shared.id, privateItem.id].includes(item.id))
    && !fs.existsSync(itemPath(b.other, shared.id)) && !fs.existsSync(itemPath(b.other, privateItem.id)),
    "the returning computer kept a deleted copy", 30000);
  await until(() => !fs.existsSync(itemPath(c.other, shared.id)), "the online computer kept a deleted copy", 30000);
  assert.equal((await returned("GET", `${VAULT}/items/${shared.id}/values`, undefined, header)).status, 404);

  // With the main unavailable, devbox's remaining already-sealed copies
  // still work, including after its own restart. (The lease stand-in does
  // not hand over.) The older shared and local-only test items stay intact.
  await process.stop();
  await returning.stop();
  const offline = b.other.start();
  const local = b.other.connect(await offline.ready());
  assert.ok(await same(local, oldMain.id, secret("main-old")), "shared copy opens after restart without main");
  assert.ok(await same(local, olderPrivate.id, secret("old-private")), "local-only copy opens without main");
});

// Before vault.run a main gives new items to My Bots. A choice of nobody
// must travel intact or be refused before adding anything, including imports.
test("an older main computer respects who may use new and imported items or refuses them", {
  skip: !process.env.KUVO_CONFORMANCE_BETA66_BOX_BIN, timeout: 180000,
}, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main", boxBinary(process.env.KUVO_CONFORMANCE_BETA66_BOX_BIN));
  const primary = main.connect(await main.start().ready());
  main.key = (await primary("GET", "kuvo/setup")).json.you.key;
  // Import needs a confirmed catalogue, even on an otherwise empty member.
  const initial = await add(primary, "Existing", secret("initial"));
  const b = await connect(t, fixture, main, primary, "devbox", undefined, { mainHears: false });
  await until(async () => (await listed(b.ask)).some(item => item.id === initial.id),
    "the main's existing catalogue did not reach the member", 30000);
  const computers = (await b.ask("GET", "kuvo/computers")).json.computers;
  const chosen = computers.find(row => row.key === main.key).features.includes("vault.run");
  const added = await b.ask("POST", VAULT + "/items", {
    kind: "note", name: "Nobody's note", values: { text: secret("nobody") }, who: [],
  }, header);
  assert.equal(added.status, chosen ? 200 : 409);

  const source = await fixture.computer("Source");
  const sourceAsk = source.connect(await source.start().ready());
  const sourceItem = await sourceAsk("POST", VAULT + "/items", {
    ...item("Imported", secret("imported")), sites: ["import.example.test"],
  }, header);
  assert.equal(sourceItem.status, 200);
  const file = path.join(path.dirname(source.home), "source.json");
  const exported = await sourceAsk("POST", VAULT + "/export", { path: file }, header);
  assert.equal(exported.status, 200);
  assert.equal(exported.json.items, 1);
  const preview = await b.ask("POST", VAULT + "/import/read", { path: file }, header);
  assert.equal(preview.status, 200);
  assert.equal(preview.json.items.length, 1);
  const ids = [preview.json.items[0].id];
  const imported = await b.ask("POST", VAULT + "/import/add", { token: preview.json.token, ids, who: [] }, header);
  assert.equal(imported.status, 200);
  assert.deepEqual(imported.json.failed.map(item => item.sourceId), chosen ? [] : ids);
  assert.deepEqual(imported.json.added.map(item => item.sourceId), chosen ? ids : []);
  const expected = [initial.id];
  if (chosen) expected.push(added.json.item.id, imported.json.added[0].id);
  for (const ask of [primary, b.ask]) {
    assert.deepEqual((await listed(ask)).map(item => item.id).sort(), expected.slice().sort());
    const grants = await ask("GET", VAULT + "/grants", undefined, header);
    assert.equal(grants.status, 200);
    assert.deepEqual(grants.json.grants.filter(grant => grant.item !== initial.id), []);
  }
});

async function onlyHereWhileUpdating(ask) {
  const value = secret("local");
  const kept = await add(ask, "Local", value, true);
  assert.equal(kept.onlyOnComputer, "here");
  assert.ok(await same(ask, kept.id, value));
  const shared = await ask("POST", VAULT + "/items", item("Shared", secret("shared")), header);
  assert.equal(shared.status, 409, shared.text);
  const paused = await ask("POST", VAULT + "/pause", { paused: true }, header);
  assert.equal(paused.status, 409, paused.text);
  assert.deepEqual((await listed(ask)).map(entry => entry.id), [kept.id]);
  return kept;
}

test("an older member blocks shared Vault changes but not an only-here add", { timeout: 45000 }, async t => {
  const { computer, relay } = await bench(t);
  const main = await computer("Main");
  const { member, save } = seedPeerSetup(main.home, relay.url);
  const now = Date.now();
  save("run/peer-agents.json", { [member.key]: { at: now, heard: now, kind: "machine", list: [], features: ["sessions", "bots", "vault", "vault.copies"] } });
  const ask = main.connect(await main.start().ready());
  const kept = await onlyHereWhileUpdating(ask);
  const values = path.join(main.home, "box/vault/values");
  assert.deepEqual(fs.readdirSync(values), [kept.id]);
});

// The same with a released kuvo-box that old (KUVO_TEST_OLD_BOX_BIN: 0.8.0-beta.57).
test("a released older member blocks shared Vault changes but not an only-here add", {
  skip: !process.env.KUVO_TEST_OLD_BOX_BIN && "Give the released beta.57 box: KUVO_TEST_OLD_BOX_BIN", timeout: 120000,
}, async t => {
  const fixture = await bench(t);
  const main = await fixture.computer("Main");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const older = await fixture.computer("devbox", boxBinary(process.env.KUVO_TEST_OLD_BOX_BIN));
  const invite = await primary("POST", "kuvo/computers/add/code", {}, header);
  assert.equal(invite.status, 201, invite.text);
  await until(() => fixture.leases.leaseFor(setup.setup), "main never claimed its lease", 30000);
  const joined = await older.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const previous = older.start();
  const ask = older.connect(await previous.ready());
  const key = (await ask("GET", "kuvo/setup")).json.you.key;
  const heard = await until(async () => (await primary("GET", "kuvo/computers")).json?.computers?.find(row =>
    row.key === key && row.reach === "connected" && row.features?.length), "main did not hear devbox", 30000);
  assert.ok(!["vault.copies", "vault.grants-default", "vault.pause-setup"].every(name => heard.features.includes(name)),
    "this release already takes Vault changes: give an older one");
  const kept = await onlyHereWhileUpdating(primary);
  assert.equal(fs.existsSync(itemPath(older, kept.id)), false);

  // Once the member updates, it learns where the item is kept, never its value.
  await previous.stop();
  const updated = older.connect(await older.start(boxBinary()).ready());
  const row = await until(async () => (await listed(updated)).find(entry => entry.id === kept.id),
    "the private item's metadata did not catch up", 30000);
  assert.equal(row.onlyOnComputer, setup.you.key);
  assert.equal(row.availableHere, false);
  assert.equal(fs.existsSync(itemPath(older, kept.id)), false);
  assert.ok(await same(primary, kept.id, secret("local")));
});

test("a pending private item migration cannot undo a successful revocation", { timeout: 60000 }, async t => {
  const { computer, relay } = await bench(t);
  const member = await computer("Lab");
  const { main, save } = seedPeerSetup(member.home, relay.url, 2, 2, undefined, {
    vaultCatalog: { sequence: 1, value: { items: [] } },
  });
  const announce = features => save("run/peer-agents.json", {
    [main.key]: { at: Date.now(), heard: Date.now(), kind: "machine", list: [], features },
  });
  announce(["vault.copies"]);
  const first = member.start();
  const ask = member.connect(await first.ready());
  const who = { bot: "bot_fixture1" };
  const added = await ask("POST", VAULT + "/items", { ...item("Local", secret("local"), true), who: [who] }, header);
  assert.equal(added.status, 200, added.text);
  const id = added.json.item.id;
  await first.stop();

  // The main has updated but cannot be reached to confirm the item and its grants.
  announce(["vault.copies", "vault.grants-default", "vault.pause-setup", "vault.run"]);
  const local = member.connect(await member.start().ready());
  await until(() => fs.existsSync(path.join(member.home, "box/vault/copy-intents-v1", id)),
    "the item was not queued for migration", 15000);
  const revoke = await local("POST", VAULT + "/grants", { item: id, who, how: null }, header, 30000);
  assert.equal(revoke.status, 409, revoke.text);
});
