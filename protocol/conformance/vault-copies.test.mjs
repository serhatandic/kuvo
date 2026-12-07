// Real joined residents with disposable system-key stand-ins. The signed
// setup catalogue carries metadata; each resident keeps its own sealed values.
import assert from "node:assert/strict";
import fs from "node:fs";
import { generateKeyPairSync } from "node:crypto";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { relayAddress, until } from "./adapter.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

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
async function connect(t, bench, main, primary, name, old) {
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
  const process = other.start();
  const ask = other.connect(await process.ready());
  const key = (await ask("GET", "kuvo/setup")).json.you.key;
  for (const [from, to] of [[primary, key], [ask, main.key]]) {
    await until(async () => (await from("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === to && row.reach === "connected" && row.features?.includes("vault.copies")),
      `${name} did not hear the setup's vault capability`, 30000);
  }
  return { other, process, ask, key };
}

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
    assert.equal(overRelay.json.message, "Saved values are shown only in Kuvo on the computer that keeps them, never sent to another computer. Open it on that computer, or show it from Kuvo on your own computer if it’s shared there.");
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
  assert.equal(devOnly.line, "Its value is shown only in Kuvo on devbox.");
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
    const link = fs.readFileSync(path.join(computer.home, "run/link.json"), "utf8");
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
