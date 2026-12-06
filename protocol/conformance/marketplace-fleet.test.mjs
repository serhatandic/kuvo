// Three real residents, setup-wide integration metadata and machine-local legacy entries.
// The relay and engine are stand-ins; no provider credentials or external services.
import assert from "node:assert/strict";
import test from "node:test";
import fs from "node:fs";
import path from "node:path";
import { boxBinary, until, write, readJSON } from "./adapter.mjs";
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
  const primary = a.connect(await a.start().ready());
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
  assert.deepEqual(deskSignIn.actions.map(a => a.id), ["sign-out", "sign-in-again"]);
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
  const revision = readJSON(path.join(main.home, "run/link.json")).shared.marketplaceInstallations.sequence;
  const returning = away.connect(await away.start().ready());
  await until(async () => {
    const detail = await returning("GET", base + "/example", undefined, header);
    return detail.status === 200 && readJSON(path.join(away.home, "run/link.json")).shared.marketplaceInstallations.sequence === revision;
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
