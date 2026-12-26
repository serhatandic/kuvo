// Three real residents, setup-wide integration metadata and machine-local legacy entries.
// The relay and engine are stand-ins; no provider credentials or external services.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import { isDeepStrictEqual as isDeep } from "node:util";
import test from "node:test";
import fs from "node:fs";
import path from "node:path";
import { boxBinary, openLine, until, write, readJSON } from "./adapter.mjs";
import { bench } from "./bench.mjs";

test("an integration reaches every computer, away computers are offered again, and old URLs are spotted", {
  timeout: 150000,
}, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  // Desk's box can't reach a safe store, as on Linux or a Mac without Kuvo Helper (#5573).
  // (Windows always has DPAPI: there the stand-in for it is used.)
  const keyFile = process.platform !== "win32";
  const a = await computer("Studio");
  const b = await computer("Desk", undefined, () => (keyFile ? { KUVO_TEST_VAULT_STORE: "missing" } : {}));
  const c = await computer("Lab");
  const app = { "x-kuvo-from": "app" };
  // The fixture homes must have settings owned by the resident, just as real installed boxes do.
  write(path.join(a.home, "box/opencode.json"), "{}");
  // (A debug build says what it sends to the other computers.)
  const counted = { KUVO_TEST_RELAY_TRAFFIC: "1" };
  const studio = a.start(undefined, counted), reached = await studio.ready();
  const primary = a.connect(reached);
  const setup = (await primary("GET", "kuvo/setup")).json;
  const join = async box => {
    const invite = await primary("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
    const joined = await box.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    const proc = box.start(undefined, counted);
    return { proc, call: box.connect(await proc.ready()) };
  };
  write(path.join(b.home, "box/opencode.json"), JSON.stringify({ mcp: { servers: {
    "Old-Docs": { type: "remote", url: "https://docs.example.test/mcp", disabled: true },
  } } }));
  write(path.join(c.home, "box/opencode.json"), JSON.stringify({ mcp: { servers: {
    "Old-Other": { type: "remote", url: "https://another.example.test/mcp", disabled: true },
  } } }));
  const desk = await join(b), lab = await join(c);
  const base = "kuvo/marketplace/apps";
  const row = name => answer => answer.json?.computers?.find(c => c.name === name);
  await until(async () => {
    const r = await primary("GET", "kuvo/marketplace", undefined, app);
    return r.json?.computers?.length === 3 && r.json.computers.every(c => c.available);
  }, "Computers did not hear of each other.");
  const checked = await primary("POST", base + "/custom", { input: "https://docs.example.test/mcp", title: "Docs", check: true }, app);
  assert.equal(checked.status, 200, checked.text);
  assert.equal(checked.json.duplicates?.length, 1, checked.text);
  assert.equal(checked.json.duplicates[0].title, "Old-Docs");
  assert.equal(checked.json.duplicates[0].computerName, "Desk");
  const duplicate = await primary("POST", base + "/custom", { title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth" }, app);
  assert.equal(duplicate.status, 409, duplicate.text);
  const kept = await primary("POST", base + "/custom", {
    title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth", duplicateAction:"use-existing", existing:checked.json.duplicates[0].id,
  }, app);
  assert.equal(kept.json.id, checked.json.duplicates[0].id);
  const added = await primary("POST", base + "/custom", {
    title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth", duplicateAction:"replace", duplicates:checked.json.duplicates,
  }, app);
  assert.equal(added.status, 200, added.text);
  assert.deepEqual(added.json.problems, []);
  const connections = base + "/docs/connections";
  const result = await until(async () => {
    const r = await primary("GET", connections, undefined, app);
    return r.status === 200 && r.json.computers.every(c => c.state === "not-signed-in") && r;
  }, "The addition did not reach all three computers.", 30000);
  assert.equal(result.json.computers.length, 3);
  assert.equal(result.json.offered.length, 3);
  // The actual peer residents keep their own credentials even with a fresh vault.
  // This token fixture requires no provider request, and only the addressed
  // resident may save it. A mistaken coordinator request must fail.
  const deskKey = row("Desk")(result).key;
  const tokenAdded = await primary("POST", base + "/custom", {
    title: "Token example", url: "https://token.example.test/mcp", auth: "token",
  }, app);
  assert.equal(tokenAdded.status, 200, tokenAdded.text);
  const tokenApp = base + "/token-example";
  const deskDetail = await until(async () => {
    const r = await desk.call("GET", tokenApp, undefined, app);
    return r.status === 200 && r;
  }, "The token app did not reach Desk.");
  assert.equal(deskDetail.json.connection, "sign-in");
  const wrong = await primary("POST", tokenApp + "/connect", { computer: deskKey, token: "test-fixture-token" }, app);
  assert.equal(wrong.status, 409, wrong.text);
  const connected = await desk.call("POST", tokenApp + "/connect", { computer: deskKey, token: "test-fixture-token" }, app);
  assert.equal(connected.status, 200, connected.text);
  assert.equal(connected.json.connection, "ready");
  // Its vault was made for the sign-in, its key in a file only this account can read.
  if (keyFile) {
    const file = path.join(b.home, "box/vault/unlock.key");
    assert.equal(fs.statSync(file).size, 32);
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  }
  await until(async () => {
    const r = await primary("GET", tokenApp + "/connections", undefined, app);
    return row("Desk")(r)?.state === "connected" &&
      row("Studio")(r)?.state === "not-signed-in" &&
      row("Lab")(r)?.state === "not-signed-in";
  }, "The sign-in was not kept only on Desk.");
  assert.ok(readJSON(path.join(b.home, "box/marketplace/mcp-tools-v1.json"))["marketplace-token-example"]);
  assert.ok(!readJSON(path.join(a.home, "box/marketplace/mcp-tools-v1.json"))["marketplace-token-example"]);
  const checkedDetail = await primary("GET", tokenApp, undefined, app);
  const { count, of, words } = checkedDetail.json.signedIn;
  assert.deepEqual({ count, of, words }, { count: 1, of: 3, words: "Signed in on 1 of 3 computers" });
  assert.deepEqual(checkedDetail.json.signIns.map(r => [r.name, r.here, r.state]).sort((a,b) => a[0].localeCompare(b[0])), [
    ["Desk", false, "signed-in"], ["Lab", false, "not-signed-in"], ["Studio", true, "not-signed-in"],
  ]);
  const deskSignIn = checkedDetail.json.signIns.find(r => r.name === "Desk");
  assert.equal(typeof deskSignIn.at, "number");
  assert.deepEqual(deskSignIn.actions.map(a => a.id), ["turn-off", "sign-out", "sign-in-again"]);
  // A page open at Desk's row, on Studio, follows what's turned off and on. That's Studio's to say:
  // turned off here, it's told at once, and no computer sends another anything about it. Turned off
  // on Desk, Desk is asked once and answers once.
  const procs = [studio, desk.proc, lab.proc];
  // What computers send each other anyway, every few seconds.
  const beats = /^(activity|agents|agentsAt|archiveCopy|archiveAt|docs|limits|noticeCopy|noticeMarks|other|seat\.insights|setupLists\w*)$/;
  const sent = async change => {
    const before = procs.map(proc => proc.log().length);
    await change();
    // (What it set off would have gone by now.)
    await delay(1000);
    return procs.flatMap((proc, i) => [...proc.log().slice(before[i]).matchAll(/relay-frame (\S+) (\d+)/g)]
      .filter(([, kind]) => !beats.test(kind)).map(([, , bytes]) => [["Studio", "Desk", "Lab"][i], Number(bytes)]));
  };
  // (The Work Queue's own beat goes the same way as these: a few tries, and one without it.)
  const sends = async (from, change) => {
    let frames;
    for (let i = 0; i < 6; i++) {
      frames = await sent(() => change(i % 2 ? "turn-on" : "turn-off"));
      if (i % 2 === 0 && isDeep(frames.map(([name]) => name), from)) { await change("turn-on"); return frames; }
    }
    assert.fail(`${JSON.stringify(frames)} instead of one each from ${JSON.stringify(from)}`);
  };
  const open = await openLine(reached, "", "kuvo/marketplace/turned/events", app, 60000);
  const told = open.frames();
  let n = (await told.next()).value.n;
  const turn = (body, name) => async which => {
    const r = await primary("POST", `${tokenApp}/${which}`, body, app);
    assert.equal(r.status, 200, r.text);
    const line = (await told.next()).value;
    assert.deepEqual([line.n, line.id, line.app.signIns.find(r => r.name === name).state === "off"], [++n, "token-example", which === "turn-off"]);
  };
  await sends([], turn({}, "Studio"));
  const asked = await sends(["Studio", "Desk"], turn({ computer: deskKey }, "Desk"));
  t.diagnostic(`turned off on Desk: ${asked.map(([name, bytes]) => `${name} sent ${bytes} bytes`).join(", ")}`);
  open.close();
  await lab.proc.stop();
  await until(async () => row("Lab")(await primary("GET", connections, undefined, app))?.state === "away", "Lab stayed available.", 90000);
  const away = await primary("GET", connections, undefined, app);
  assert.ok(!away.json.offered.includes(row("Lab")(away).key));
  const awayDetail = await primary("GET", tokenApp, undefined, app);
  assert.equal(awayDetail.json.signIns.find(c => c.name === "Lab").state, "away");
  assert.deepEqual(awayDetail.json.signIns.find(c => c.name === "Lab").actions, []);
  const addedAway = await primary("POST", base + "/custom", {
    title:"Other", url:"https://another.example.test/mcp", auth:"open",
  }, app);
  assert.equal(addedAway.status, 200, addedAway.text);
  assert.ok(addedAway.json.uncheckedComputers.some(c => c.name === "Lab"));
  const back = c.start();
  await back.ready();
  await until(async () => {
    const r = await primary("GET", connections, undefined, app);
    return r.json?.offered?.includes(row("Lab")(r)?.key);
  }, "Lab wasn't offered again.", 30000);
  // No reminder as it returns (#5571): the integration's own row says what's missing there.
  const listed = await until(async () => {
    const r = await primary("GET", "kuvo/marketplace", undefined, app);
    const item = r.json?.areas?.[0]?.items?.find(i => i.id === "token-example");
    return item?.signedIn?.dots?.find(d => d.name === "Lab")?.state === "not-yet" && r;
  }, "Lab's row didn't offer it again when Lab returned.", 30000);
  assert.equal(listed.json.reminders, undefined);
  assert.equal((await primary("POST", "kuvo/marketplace/reminders/later", { computer: row("Lab")(away).key }, app)).status, 200);
  const returningDuplicate = await until(async () => {
    const r = await primary("GET", base + "/other/duplicates", undefined, app);
    return r.json?.duplicates?.find(d => d.title === "Old-Other") && r;
  }, "Returning Lab's old integration wasn't offered.", 30000);
  const replaced = await primary("POST", base + "/other/add", {
    duplicateAction:"replace", duplicates:returningDuplicate.json.duplicates,
  }, app);
  assert.equal(replaced.status, 200, replaced.text);
  assert.deepEqual(replaced.json.problems, []);
  const deskApps = await desk.call("GET", "kuvo/marketplace", undefined, app);
  assert.ok(!deskApps.json.areas[0].items.some(a => a.title === "Old-Docs"));
});

test("a removed custom integration has a clear answer and its name can be used again while a computer is away", {
  timeout: 150000,
}, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const main = await computer("Studio"), away = await computer("Lab", process.env.KUVO_TEST_OLD_BOX_BIN ? boxBinary(process.env.KUVO_TEST_OLD_BOX_BIN) : boxBinary());
  const header = { "x-kuvo-from": "app" };
  const base = "kuvo/marketplace/apps";
  const body = { title: "Example", url: "https://example.test/mcp", auth: "open" };
  for (const box of [main, away]) write(path.join(box.home, "box/opencode.json"), "{}");
  const call = main.connect(await main.start().ready());
  const setup = (await call("GET", "kuvo/setup")).json;
  const invite = await call("POST", "kuvo/computers/add/code", {}, header);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
  const joined = await away.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const lab = away.start();
  const remote = away.connect(await lab.ready());
  assert.equal((await call("POST", base + "/custom", body, header)).status, 200);
  await until(async () => (await remote("GET", base + "/example", undefined, header)).status === 200, "Lab did not receive the first integration.");
  await lab.stop();
  const invalid = await call("DELETE", base + "/example", {scope:null}, header);
  assert.equal(invalid.status, 400, invalid.text);
  assert.equal((await call("GET", base + "/example", undefined, header)).status, 200);
  assert.equal((await call("DELETE", base + "/example", undefined, header)).status, 200);
  const detail = await call("GET", base + "/example", undefined, header);
  assert.equal(detail.status, 404);
  assert.equal(detail.json.message, "This integration is no longer installed. Refresh Marketplace.");
  const list = await call("GET", "kuvo/marketplace", undefined, header);
  assert.ok(!list.json.areas[0].items.some(row => row.id === "example"));
  const check = await call("POST", base + "/custom", {input:body.url,title:body.title,check:true}, header);
  assert.equal(check.json.nameTaken, false);
  assert.equal((await call("POST", base + "/custom", body, header)).status, 200);
  const revision = readSetup(path.join(main.home, "run/link.json")).shared.marketplaceInstallations.sequence;
  const returning = away.connect(await away.start().ready());
  await until(async () => {
    const detail = await returning("GET", base + "/example", undefined, header);
    return detail.status === 200 && readSetup(path.join(away.home, "run/link.json")).shared.marketplaceInstallations.sequence === revision;
  }, "Lab did not receive the new integration revision.");
});

// The older main doesn't attach a Marketplace snapshot. Its existing signed
// commit receipt and the ordinary setup replication must still confirm Delete.
test("a newer member confirms a beta.57 main's committed removal", {
  skip: !process.env.KUVO_TEST_OLD_BOX_BIN, timeout: 150000,
}, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const main = await computer("Studio", boxBinary(process.env.KUVO_TEST_OLD_BOX_BIN));
  const member = await computer("Desk");
  const header = { "x-kuvo-from": "app" };
  const base = "kuvo/marketplace/apps";
  const body = { title: "Example", url: "https://example.test/mcp", auth: "open" };
  for (const box of [main, member]) write(path.join(box.home, "box/opencode.json"), "{}");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, header);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
  const joined = await member.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const desk = member.connect(await member.start().ready());
  assert.equal((await primary("POST", base + "/custom", body, header)).status, 200);
  await until(async () => (await desk("GET", base + "/example", undefined, header)).status === 200, "Desk did not receive the integration.");
  const removed = await desk("DELETE", base + "/example", undefined, header);
  assert.equal(removed.status, 200, removed.text);
  assert.ok(removed.json.receipt, removed.text);
  assert.equal((await primary("GET", base + "/example", undefined, header)).status, 404);
  assert.equal((await desk("GET", base + "/example", undefined, header)).status, 404);
  const check = await desk("POST", base + "/custom", {input:body.url,title:body.title,check:true}, header);
  assert.equal(check.json.nameTaken, false);
  const readded = await desk("POST", base + "/custom", body, header);
  assert.equal(readded.status, 200, readded.text);
  assert.equal((await primary("GET", base + "/example", undefined, header)).status, 200);
});

// A token pasted once on Studio is saved on Desk and Lab over the vault's encrypted lane (#5571),
// each keeping it in its own vault. Neither the relay's traffic nor any file in any home has it in
// plain text (or base64): only sealed copies.
// A token is checked with the service before it's kept anywhere (#5571). Here the service can't
// be reached, so it can't be told: nothing is kept or sent. (A service that takes it, and the copy
// to the other computers, is in marketplace-oauth.test.mjs, with the fixture service.)
test("a token that can't be checked is kept nowhere, and never in plain text", {
  timeout: 150000,
}, async t => {
  const { computer, leases, relay } = await bench(t, { presenceEvents: true });
  const a = await computer("Studio"), b = await computer("Desk"), c = await computer("Lab");
  const app = { "x-kuvo-from": "app" };
  for (const box of [a, b, c]) write(path.join(box.home, "box/opencode.json"), "{}");
  const studio = a.start();
  const primary = a.connect(await studio.ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const join = async box => {
    const invite = await primary("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
    const joined = await box.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    const proc = box.start();
    return { proc, call: box.connect(await proc.ready()) };
  };
  const desk = await join(b), lab = await join(c);
  await until(async () => {
    const r = await primary("GET", "kuvo/marketplace", undefined, app);
    return r.json?.computers?.length === 3 && r.json.computers.every(c => c.available);
  }, "Computers did not hear of each other.");
  const base = "kuvo/marketplace/apps";
  const added = await primary("POST", base + "/custom", { title: "Token example", url: "https://token.example.test/mcp", auth: "token" }, app);
  assert.equal(added.status, 200, added.text);
  const tokenApp = base + "/token-example";
  const ready = await until(async () => {
    const r = await primary("GET", tokenApp, undefined, app);
    return r.status === 200 && r.json.signIns?.length === 3 && r.json.signIns.every(s => s.pick?.enabled) && r;
  }, "The token integration didn't reach the other computers.", 30000);
  assert.equal(ready.json.signedIn.action.title, "Sign In on 3 Computers");
  assert.equal(ready.json.pick.go, "Save on {count} Computers");
  assert.equal(ready.json.pick.checking, "Checking the token…");
  assert.ok(!JSON.stringify(ready.json).includes("Kuvo there"));
  const all = ready.json.signIns.map(s => s.computer);
  const secret = "vault-lane-token-fixture-5571-only-for-this-test";
  const delivered = relay.delivered.length;
  const saved = await primary("POST", tokenApp + "/save-token", { token: secret, computers: all }, app);
  assert.equal(saved.status, 502, saved.text);
  assert.equal(saved.json.message, "Couldn’t reach Token example to check the token. Try again.");
  for (const [call, name] of [[primary, "Studio"], [desk.call, "Desk"], [lab.call, "Lab"]]) {
    const detail = await call("GET", tokenApp, undefined, app);
    assert.equal(detail.json.connection, "sign-in", `${name}: ${detail.text}`);
  }
  // Never in plain text: not in what the relay carried, nor in any computer's own output, nor
  // in any file of any home.
  const forms = [Buffer.from(secret), Buffer.from(Buffer.from(secret).toString("base64url")), Buffer.from(Buffer.from(secret).toString("base64"))];
  for (const { payload } of relay.delivered.slice(delivered)) {
    assert.ok(!forms.some(form => payload.includes(form)), "the relay carried the token in plain text");
  }
  for (const [proc, name] of [[studio, "Studio"], [desk.proc, "Desk"], [lab.proc, "Lab"]]) {
    const output = Buffer.from(proc.log());
    assert.ok(!forms.some(form => output.includes(form)), `${name}'s output has the token`);
  }
  const files = folder => fs.readdirSync(folder, { withFileTypes: true }).flatMap(entry => {
    const full = path.join(folder, entry.name);
    return entry.isDirectory() ? files(full) : entry.isFile() ? [full] : [];
  });
  // (The boxes are running: a short-lived lock file may be gone by the time it's read.)
  const read = file => { try { return fs.readFileSync(file); } catch (error) { if (error.code === "ENOENT") return Buffer.alloc(0); throw error; } };
  for (const box of [a, b, c]) {
    for (const file of files(box.home)) {
      const bytes = read(file);
      assert.ok(!forms.some(form => bytes.includes(form)), `${file} has the token in plain text`);
    }
  }
});

// Marketplace says "not added" only from a list the main computer has confirmed (#5737: a main
// that answered late showed "Added 0" and offered Connect for both added integrations). The
// main is held still by its own PID, as a computer that's there but doesn't answer.
const page = "kuvo/marketplace", fromApp = { "x-kuvo-from": "app" };
const apps = answer => answer.json?.areas?.find(area => area.id === "apps");
const lists = (answer, id = "example") => apps(answer)?.items?.find(row => row.id === id);
const listedAdded = (answer, id) => lists(answer, id)?.added === true;
const offersAdd = (answer, id) => (lists(answer, id)?.actions ?? []).some(action => action.id === "add" && action.enabled !== false);
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function twoComputers(t) {
  const { computer, leases, relay } = await bench(t, { presenceEvents: true });
  const studio = await computer("Studio"), desk = await computer("Desk");
  for (const box of [studio, desk]) write(path.join(box.home, "box/opencode.json"), "{}");
  const mainProc = studio.start();
  const main = studio.connect(await mainProc.ready());
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, fromApp);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
  const joined = await desk.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const pair = { studio, desk, main, relay, deskProc: desk.start() };
  pair.member = desk.connect(await pair.deskProc.ready());
  const added = await main("POST", "kuvo/marketplace/apps/custom", { title: "Example", url: "https://example.test/mcp", auth: "open" }, fromApp);
  assert.equal(added.status, 200, added.text);
  await until(async () => listedAdded(await pair.member("GET", page, undefined, fromApp)), "Desk never listed the integration as added.", 30000);
  const tools = path.join(desk.home, "box/marketplace/mcp-tools-v1.json");
  pair.deskTools = () => Object.keys(readJSON(tools));
  // (The list is written down first, and then in use by Desk's agents.)
  await until(() => fs.existsSync(tools) && pair.deskTools().length, "Desk's agents never got the integration.", 30000);
  assert.deepEqual(pair.deskTools(), ["marketplace-example"]);
  let held = false;
  pair.hold = () => { process.kill(mainProc.child.pid, "SIGSTOP"); held = true; };
  pair.release = () => { if (held) process.kill(mainProc.child.pid, "SIGCONT"); held = false; };
  // Desk away: stopped, then Cloudflare Docs added on the main meanwhile, then Desk back.
  pair.addWhileDeskAway = async ({ holdMain }) => {
    await pair.deskProc.stop();
    const docs = await main("POST", "kuvo/marketplace/apps/cloudflare-docs/add", {}, fromApp);
    assert.equal(docs.status, 200, docs.text);
    if (holdMain) pair.hold();
    pair.deskProc = desk.start();
    pair.member = desk.connect(await pair.deskProc.ready());
  };
  return pair;
}

async function timed(call) {
  const started = Date.now();
  const answer = await call();
  return { answer, took: Date.now() - started };
}

// Each read of Desk's page until `done`: what's added shows, nothing that may be added elsewhere
// is offered to add, and no Added count is given, until the main has confirmed the list.
async function watchDesk(pair, done, why, timeout) {
  const seen = [];
  const last = await until(async () => {
    const answer = await pair.member("GET", page, undefined, fromApp);
    assert.equal(answer.status, 200, answer.text);
    seen.push(answer.json.listState);
    if (!answer.json.areas.length) return false;
    assert.ok(listedAdded(answer, "example"), `Desk's page lost what it knows is added: ${answer.text.slice(0, 400)}`);
    if (answer.json.listState !== "confirmed") {
      assert.ok(!offersAdd(answer, "cloudflare-docs"), `Desk offered to add Cloudflare Docs from an unconfirmed list (${answer.json.listState})`);
      assert.equal(apps(answer).filters.find(f => f.id === "added")?.count, undefined, "an Added count from an unconfirmed list");
      assert.equal(typeof answer.json.readAgainIn, "number", "the page follows by itself");
    }
    return done(answer) && answer;
  }, why, timeout);
  return { last, seen };
}

const holdable = { skip: boxBinary().typescript || process.platform === "win32", timeout: 150000 };

test("an integration added while a computer was away is never offered to add there while the main answers late", holdable, async t => {
  const pair = await twoComputers(t);
  await pair.addWhileDeskAway({ holdMain: true });
  try {
    const later = setTimeout(pair.release, 4000);
    const { last, seen } = await watchDesk(pair, answer => answer.json.listState === "confirmed" && listedAdded(answer, "cloudflare-docs"),
      "Desk never showed Cloudflare Docs as added once the main answered.", 40000);
    clearTimeout(later);
    assert.ok(seen.includes("checking") || seen.includes("unanswered"), `Desk's list was never shown as unconfirmed: ${seen}`);
    assert.equal(last.json.readAgainIn, undefined);
  } finally { pair.release(); }
});

test("while the main computer doesn't answer, the page says so and offers nothing to add, then clears by itself", holdable, async t => {
  const pair = await twoComputers(t);
  await pair.addWhileDeskAway({ holdMain: true });
  try {
    const { last } = await watchDesk(pair, answer => answer.json.listState === "unanswered", "Desk never said the main isn't answering.", 40000);
    assert.match(apps(last).line, /^Studio isn’t answering/, apps(last).line);
    assert.ok(apps(last).actions.every(action => action.enabled === false), "Add Integration stays off while the main doesn't answer");
    const sheet = await pair.member("GET", "kuvo/marketplace/apps/cloudflare-docs", undefined, fromApp);
    assert.equal(sheet.status, 200, sheet.text);
    assert.equal(sheet.json.installed, false);
    assert.ok(sheet.json.actions.every(action => action.enabled === false), sheet.text);
    assert.match(sheet.json.status.words, /Studio isn’t answering/, sheet.text);
    assert.deepEqual(pair.deskTools(), ["marketplace-example"], "nothing was cleaned away");
    pair.release();
    await watchDesk(pair, answer => answer.json.listState === "confirmed" && listedAdded(answer, "cloudflare-docs"),
      "Desk's page didn't clear once the main answered.", 40000);
  } finally { pair.release(); }
});

test("connected and up to date, the page is confirmed at the first read", holdable, async t => {
  const pair = await twoComputers(t);
  const docs = await pair.main("POST", "kuvo/marketplace/apps/cloudflare-docs/add", {}, fromApp);
  assert.equal(docs.status, 200, docs.text);
  // (By its tools, which Desk's agents get once the list is in use there, not only written down.)
  await until(() => pair.deskTools().includes("marketplace-cloudflare-docs"),
    "Desk never received the main's list.", 30000);
  const { answer, took } = await timed(() => pair.member("GET", page, undefined, fromApp));
  t.diagnostic(`Desk's page took ${took} ms`);
  assert.equal(answer.json.listState, "confirmed", answer.text.slice(0, 400));
  assert.ok(listedAdded(answer, "cloudflare-docs"));
  assert.ok(took < 1500, `Desk's page took ${took} ms`);
});

test("a connection lost for a few seconds leaves the list unconfirmed after reconnect until the main's update arrives", holdable, async t => {
  const pair = await twoComputers(t);
  await watchDesk(pair, answer => answer.json.listState === "confirmed" && listedAdded(answer, "example"),
    "Desk never confirmed its list.", 30000);
  const boxes = readSetup(path.join(pair.studio.home, "run/link.json")).shared.membershipAndAccess.value.boxes;
  const address = name => Buffer.from(boxes.find(box => box.name === name).address, "base64url");
  // Desk loses its relay connection for a few seconds while the main adds an integration and
  // nothing on Desk reads its page.
  const back = pair.relay.disconnect(address("Desk"));
  let hold;
  try {
    await until(() => !pair.relay.has(address("Desk")), "The relay never saw Desk leave.", 10000, 20);
    const added = await pair.main("POST", "kuvo/marketplace/apps/cloudflare-docs/add", {}, fromApp);
    assert.equal(added.status, 200, added.text);
    await delay(2500);
    // Hold the main's answer back so its ordinary update can't arrive first: right after
    // reconnecting Desk must not call the old list confirmed.
    hold = pair.relay.intercept(address("Studio"), address("Desk"), () => true);
    back();
    await until(() => pair.relay.has(address("Desk")), "Desk never reconnected.", 30000, 20);
    const answer = await pair.member("GET", page, undefined, fromApp, 30000);
    assert.equal(answer.status, 200, answer.text);
    assert.notEqual(answer.json.listState, "confirmed", `Desk called its old list confirmed after a short connection loss: ${answer.text.slice(0, 400)}`);
    assert.ok(!offersAdd(answer, "cloudflare-docs"), `Desk offered to add what the main added while it was away: ${answer.text.slice(0, 400)}`);
  } finally {
    back();
    hold?.();
  }
  await watchDesk(pair, answer => answer.json.listState === "confirmed" && listedAdded(answer, "cloudflare-docs"),
    "Desk never confirmed the main's list after reconnecting.", 40000);
});

test("right after a start the page is loading or lists what's added, never an empty list", holdable, async t => {
  const pair = await twoComputers(t);
  pair.hold();
  try {
    await pair.deskProc.stop();
    pair.deskProc = pair.desk.start();
    pair.member = pair.desk.connect(await pair.deskProc.ready());
    const { last } = await watchDesk(pair, answer => answer.json.areas.length > 0, "Desk's page never listed anything after its start.", 20000);
    assert.notEqual(last.json.listState, "confirmed");
    assert.deepEqual(pair.deskTools(), ["marketplace-example"]);
  } finally { pair.release(); }
});

test("Connect on an added integration opens it, and one removed goes on the other computer", {
  skip: boxBinary().typescript, timeout: 150000,
}, async t => {
  const pair = await twoComputers(t);
  const again = await pair.member("POST", "kuvo/marketplace/apps/example/add", {}, fromApp);
  assert.equal(again.status, 200, again.text);
  assert.equal(again.json.alreadyAdded, true, again.text);
  // Removed on Desk: gone there at once, and on the main.
  const removed = await pair.member("DELETE", "kuvo/marketplace/apps/example", undefined, fromApp);
  assert.equal(removed.status, 200, removed.text);
  assert.ok(!lists(await pair.member("GET", page, undefined, fromApp)), "still listed on Desk");
  assert.ok(!lists(await pair.main("GET", page, undefined, fromApp)), "still listed on the main");
  // Added again and removed on the main: it goes on Desk when the list arrives, its tools too.
  const readded = await pair.main("POST", "kuvo/marketplace/apps/custom", { title: "Example", url: "https://example.test/mcp", auth: "open" }, fromApp);
  assert.equal(readded.status, 200, readded.text);
  await until(async () => listedAdded(await pair.member("GET", page, undefined, fromApp)), "Desk never listed it again.", 30000);
  assert.equal((await pair.main("DELETE", "kuvo/marketplace/apps/example", undefined, fromApp)).status, 200);
  await until(async () => !lists(await pair.member("GET", page, undefined, fromApp)), "Desk still lists the removed integration.", 30000);
  await until(() => pair.deskTools().length === 0, "Desk kept the removed integration's tools.", 30000);
});

// One read of Desk's `route`, with the main's answer to Desk's check arriving in the middle of it:
// Desk starts with a list from before the main's changes, the relay keeps all the main sends it,
// the read is under way, and only then is what was kept handed over.
async function readAsMainAnswers(pair, route) {
  const boxes = readSetup(path.join(pair.studio.home, "run/link.json")).shared.membershipAndAccess.value.boxes;
  const [studio, desk] = ["Studio", "Desk"].map(name => Buffer.from(boxes.find(box => box.name === name).address, "base64url"));
  const kept = [];
  const stop = pair.relay.intercept(studio, desk, packet => kept.push(packet));
  try {
    pair.deskProc = pair.desk.start();
    pair.member = pair.desk.connect(await pair.deskProc.ready());
    await until(() => kept.length, "The main never answered Desk.", 20000);
    const reading = pair.member("GET", route, undefined, fromApp, 30000);
    // (Desk answers others meanwhile: by then the read has begun and waits for the check.)
    for (let i = 0; i < 2; i++) assert.equal((await pair.member("GET", "kuvo/setup")).status, 200);
    await delay(100);
    stop();
    for (const packet of kept) pair.relay.replay(packet);
    return await reading;
  } finally { stop(); }
}

test("a read under way as the main confirms the list answers from the confirmed list", holdable, async t => {
  const pair = await twoComputers(t);
  const own = (id, auth = "open") => ({ title: id, url: `https://${id}.example.test/mcp`, auth });
  const change = async (method, route, body) => {
    const answer = await pair.main(method, "kuvo/marketplace/apps/" + route, body, fromApp, 30000);
    assert.equal(answer.status, 200, answer.text);
  };
  const isConfirmed = answer => answer.json.listState === "confirmed";
  await change("POST", "custom", own("signed-in", "token"));
  await change("POST", "custom", own("leaving"));
  await watchDesk(pair, answer => isConfirmed(answer) && listedAdded(answer, "signed-in") && listedAdded(answer, "leaving"),
    "Desk never listed what the main added.", 30000);
  const signedIn = await pair.member("POST", "kuvo/marketplace/apps/signed-in/connect", { token: "dummy-token" }, fromApp, 30000);
  assert.equal(signedIn.json?.connection, "ready", signedIn.text);

  // Each gives whether its one answer was from a confirmed list; whatever it says has to be true.
  const reads = {
    [page]: answer => {
      const shown = apps(answer).items.filter(row => row.added).map(row => row.id).sort();
      const count = apps(answer).filters.find(filter => filter.id === "added").count;
      assert.equal(lists(answer, "signed-in").connection, "ready", answer.text);
      assert.ok(!offersAdd(answer, "cloudflare-docs"), `Desk offered to add Cloudflare Docs, which is added (${answer.json.listState}, Added ${count})`);
      if (!isConfirmed(answer)) {
        assert.equal(count, undefined, "an Added count from an unconfirmed list");
        assert.equal(typeof answer.json.readAgainIn, "number", "the page follows by itself");
        return false;
      }
      assert.deepEqual(shown, ["cloudflare-docs", "example", "late-custom", "signed-in"]);
      assert.equal(count, 4);
      return true;
    },
    "kuvo/marketplace/apps/cloudflare-docs": answer => {
      assert.equal(answer.status, 200, answer.text);
      assert.ok(!answer.json.actions.some(action => action.id === "add" && action.enabled !== false), `The sheet offered to add what's added: ${answer.text}`);
      if (!answer.json.installed) assert.equal(typeof answer.json.readAgainIn, "number", "the sheet follows by itself");
      return answer.json.installed;
    },
    "kuvo/marketplace/apps/late-custom": answer => {
      assert.notEqual(answer.status, 404, `The sheet said an added integration is gone: ${answer.text}`);
      if (answer.status === 503) return false;
      assert.equal(answer.json.installed, true, answer.text);
      return true;
    },
  };
  for (const [route, check] of Object.entries(reads)) {
    await t.test(route, async t => {
      // (On a busy computer the main's answer can come after the read stopped waiting for it, and
      // the read says it's still checking: right too, but not the moment meant, so once more.)
      for (let round = 1; ; round++) {
        await pair.deskProc.stop();
        await change("POST", "cloudflare-docs/add", {});
        await change("POST", "custom", own("late-custom"));
        await change("DELETE", "leaving");
        let met;
        try {
          met = check(await readAsMainAnswers(pair, route));
        } finally {
          // As before the changes, for the next read.
          await change("DELETE", "cloudflare-docs");
          await change("DELETE", "late-custom");
          await change("POST", "custom", own("leaving"));
          await until(async () => {
            const answer = await pair.member("GET", page, undefined, fromApp);
            return isConfirmed(answer) && listedAdded(answer, "leaving") && !listedAdded(answer, "cloudflare-docs") && !lists(answer, "late-custom");
          }, "Desk never followed the main back.", 40000);
        }
        t.diagnostic(`round ${round}: ${met ? "answered from the confirmed list" : "still checking"}`);
        if (met) return;
        assert.ok(round < 4, "The main's answer never arrived during the read.");
      }
    });
  }
});
