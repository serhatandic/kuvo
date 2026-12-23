// Real joined boxes and engine stand-ins, with disposable vault key stores.
// Pause is a setup decision; activity stays in each computer's own journal.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { until } from "./adapter.mjs";
import { sessionOf } from "./engine.mjs";

const VAULT = "kuvo/vault";
const header = { "x-kuvo-from": "app" };
const secret = "fixture-only-pause-policy-password";
const privateSecret = "fixture-only-local-policy-password";

async function added(ask, name, password, onlyHere = false) {
  const result = await ask("POST", VAULT + "/items", {
    kind: "login", name, sites: ["example.test"], values: { password }, onlyHere,
  }, header);
  assert.equal(result.status, 200);
  return result.json.item;
}
async function state(ask) {
  const result = await ask("GET", VAULT, undefined, header);
  assert.equal(result.status, 200, result.text);
  return result.json.state;
}
async function pause(ask, target, paused) {
  const result = await ask("POST", VAULT + "/pause", { ...target, paused }, header);
  assert.equal(result.status, 200, result.text);
  return result.json;
}
async function grant(ask, id) {
  const result = await ask("POST", VAULT + "/grants", { item: id, who: { everyone: true }, how: "own" }, header);
  assert.equal(result.status, 200, result.text);
}
async function activity(ask, tail = "") {
  const result = await ask("GET", VAULT + "/activity" + tail, undefined, header);
  assert.equal(result.status, 200, result.text);
  return result.json;
}
function session(box, id) {
  const session = sessionOf({ id, title: "Policy fixture", directory: box.home });
  box.engine.sessions.push(session);
  return session;
}
function fill(ask, box, session, id, host, callID, name = "browser_sign_in") {
  box.engine.messages.set(session.id, [{
    id: "msg_vault_policy",
    content: [{ type: "tool", name, callID, state: { status: "running", input: { item: id } } }],
  }]);
  return ask("POST", VAULT + "/fill", {
    session: session.id, origin: `https://${host}`, purpose: "sign-in", item: id,
  }, header);
}

test("setup pauses follow an offline computer, resume only the chosen target, and activity is merged and bounded", {
  timeout: 180000,
}, async t => {
  const fixture = await bench(t);
  const a = await fixture.computer("Main");
  const b = await fixture.computer("devbox");
  const primary = a.start();
  const near = a.connect(await primary.ready());
  // Start with an existing standalone vault, so the joined catalogue is
  // initialized by its real migration rather than a test wait on wall time.
  const shared = await added(near, "Shared login", secret);
  const setup = (await near("GET", "kuvo/setup")).json;
  const invite = await near("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => fixture.leases.leaseFor(setup.setup), "main did not claim its lease");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  let member = b.start();
  let far = b.connect(await member.ready());
  const remote = (await far("GET", "kuvo/setup")).json;
  for (const [ask, key] of [[near, remote.you.key], [far, setup.you.key]]) {
    await until(async () => (await ask("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === key && row.reach === "connected"
      && row.features?.includes("vault.pause-setup") && row.features?.includes("vault.activity-merged")),
      "both computers did not hear the vault policy capabilities", 30000);
  }
  await until(async () => (await far("POST", VAULT + "/items/" + shared.id + "/same",
    { values: { password: secret } }, header)).json?.same === true, "shared copy did not arrive", 30000);
  const kept = await added(far, "On devbox only", privateSecret, true);
  assert.equal(kept.onlyOnComputer, remote.you.key);
  assert.ok((await near("GET",VAULT+"/grants",undefined,header)).json.grants.some(grant=>grant.item===kept.id&&grant.who.bots===true&&grant.how==="own"),"the canonical policy defaults to bots even when the item is local-only");
  await grant(near, shared.id);
  await grant(far, kept.id);
  await until(async () => (await far("GET", VAULT + "/grants", undefined, header)).json?.grants?.some(grant => grant.item === shared.id && grant.how === "own" && grant.who.everyone),
    "the member did not receive the shared sign-in grant", 30000);

  const mainSession = session(a, "ses_policy_main");
  const memberSession = session(b, "ses_policy_member");
  const safetySession = session(b, "ses_policy_safety");
  // Two real authorized fills create activity on different computers.
  const first = await fill(near, a, mainSession, shared.id, "example.test", "call_policy_main");
  assert.equal(first.status, 200, first.text);
  const second = await fill(far, b, memberSession, shared.id, "example.test", "call_policy_member");
  assert.equal(second.status, 200, second.text);

  const uses = (await activity(near, "?item=" + shared.id)).entries.filter(entry => entry.what === "used");
  assert.deepEqual(new Set(uses.map(entry => entry.computer)), new Set(["Main", "devbox"]));
  assert.deepEqual(new Set(uses.map(entry => entry.computerKey)), new Set([setup.you.key, remote.you.key]));
  const all = (await activity(near, "?limit=50")).entries;
  assert.ok(all.every((entry, index) => index === 0 || all[index - 1].at >= entry.at), "newest first across both journals");
  const limited = await activity(near, "?limit=1");
  assert.equal(limited.entries.length, 1, "one limit across all computers");
  assert.deepEqual([limited.entries[0].computerKey, limited.entries[0].id], [all[0].computerKey, all[0].id]);
  assert.ok(!JSON.stringify(all).includes(secret) && !JSON.stringify(all).includes(privateSecret));

  // A setup-wide global pause, item pause on a remote local-only item, and
  // bot/session pause are accepted on the main while that member is away.
  await member.stop();
  assert.equal((await pause(near, {}, true)).paused, true);
  assert.ok((await pause(near, { item: kept.id }, true)).pausedItems[kept.id]);
  assert.ok((await pause(near, { bot: memberSession.id }, true)).pausedBots[memberSession.id]);
  const quiet = await activity(near);
  assert.deepEqual(quiet.notes, ["devbox isn't answering, so its uses aren't listed."]);
  assert.ok(quiet.entries.every(entry => entry.computer === "Main"));

  member = b.start();
  far = b.connect(await member.ready());
  await until(async () => {
    const got = await state(far);
    return got.paused && got.pausedItems?.[kept.id] && got.pausedBots[memberSession.id];
  }, "the returning computer did not receive the setup's pauses", 30000);

  await pause(near, {}, false);
  await until(async () => {
    const got = await state(far);
    return !got.paused && got.pausedItems?.[kept.id] && got.pausedBots[memberSession.id];
  }, "resuming everyone cleared an unrelated pause", 30000);
  await pause(near, { bot: memberSession.id }, false);
  await until(async () => {
    const got = await state(far);
    return !got.pausedBots[memberSession.id] && got.pausedItems?.[kept.id];
  }, "resuming a bot cleared the item's pause", 30000);
  const itemRefusal = await fill(far, b, memberSession, kept.id, "example.test", "call_policy_item_paused");
  assert.equal(itemRefusal.status, 403);
  assert.match(itemRefusal.json.message, /paused/i);
  assert.ok(!itemRefusal.text.includes(privateSecret));

  // A local safety pause records the canonical bot version it observed.
  // A later unrelated item resume must not clear it; an explicit resume of
  // that same conversation must. This exercises the real wrong-site guard.
  await pause(near, { bot: safetySession.id }, true);
  await until(async () => (await state(far)).pausedBots[safetySession.id], "initial bot pause did not arrive", 30000);
  await pause(near, { bot: safetySession.id }, false);
  await until(async () => !(await state(far)).pausedBots[safetySession.id], "initial bot resume did not arrive", 30000);
  const wrong = await fill(far, b, safetySession, shared.id, "different.test", "call_policy_wrong_site");
  assert.equal(wrong.status, 403);
  assert.match(wrong.json.message, /isn't one of its sites/);
  assert.ok((await state(far)).pausedBots[safetySession.id]);
  await pause(near, { item: kept.id }, false);
  await until(async () => {
    const got = await state(far);
    return !got.pausedItems?.[kept.id] && got.pausedBots[safetySession.id];
  }, "an unrelated item resume cleared the local safety pause", 30000);
  await pause(near, { bot: safetySession.id }, false);
  await until(async () => !(await state(far)).pausedBots[safetySession.id], "explicit same-target resume did not clear the local safety pause", 30000);
  const cleared = await fill(far, b, safetySession, shared.id, "example.test", "call_policy_resumed");
  assert.equal(cleared.status, 200, cleared.text);

  await pause(near, { item: kept.id }, true);
  const removed = await near("DELETE", VAULT + "/items/" + kept.id, undefined, header);
  assert.equal(removed.status, 200, removed.text);
  await until(async () => !(await state(far)).pausedItems?.[kept.id] &&
    !(await state(near)).pausedItems?.[kept.id], "deleting an item retained its pause", 30000);
});

// The conversation is only the engine's (no coding agent here keeps it, and nothing is said over a
// conversation's own connection), so what its last messages say is all there is to go by.
// (A name that only ended in the tool's was taken as it: another server's passed for Kuvo's.)
test("a conversation read from the engine uses the vault only by a call of Kuvo's own tool, not another server's of the same name", {
  timeout: 60000,
}, async t => {
  const fixture = await bench(t);
  const box = await fixture.computer("Vault");
  const ask = box.connect(await box.start().ready());
  const item = await added(ask, "Shared login", secret);
  await grant(ask, item.id);
  const asker = session(box, "ses_vault_names");
  // Each decision must have read the engine's page: anything else that let a call in would hide
  // what this checks.
  let pages = 0;
  box.engine.messagePageRead = (id, query) => {
    if (id === asker.id && query.get("limit") === "6" && query.get("order") === "desc") pages += 1;
  };
  const decided = async (call, name) => {
    const before = pages;
    const answer = await call();
    assert.ok(pages > before, `${name}: decided without the engine's messages`);
    assert.ok(!answer.text.includes(secret) || answer.status === 200, `${name}: a refusal holds the value`);
    return answer;
  };
  const list = (name, args = {}) => decided(() => {
    box.engine.messages.set(asker.id, [{
      id: "msg_vault_names",
      content: [{ type: "tool", name, callID: "call_" + name, state: { status: "running", input: {} } }],
    }]);
    return ask("POST", VAULT + "/tools", { session: asker.id, name: "vault_items", arguments: args });
  }, name);
  const signIn = name => decided(() => fill(ask, box, asker, item.id, "example.test", "call_" + name, name), name);
  const notCalling = /this one isn't running in it/;

  // As the coding agents' steps are saved (`kuvo_…`), as Claude Code and the ACP agents say it
  // (`mcp__kuvo__…`), both with the server's old name, and by the tool's name alone.
  for (const server of ["kuvo_", "mcp__kuvo__", "kuvo-browser_", "mcp__kuvo-browser__", ""]) {
    const listed = await list(server + "vault_items");
    assert.equal(listed.status, 200, listed.text);
    assert.equal(listed.json.isError, false, `${server}vault_items: ${listed.text}`);
    const other = await list(server + "vault_items", { other: true });
    assert.equal(other.json.isError, true, `${server}vault_items with other arguments: ${other.text}`);
    assert.match(other.json.text, notCalling);
    const filled = await signIn(server + "browser_sign_in");
    assert.equal(filled.status, 200, `${server}browser_sign_in: ${filled.text}`);
  }
  // (`kuvo_browser` and `kuvo_labs` are names a server of the user's can have.)
  for (const server of ["other_", "mcp__other__", "mcp_other_", "notkuvo_", "Kuvo_", "kuvo_labs_", "mcp__kuvo_browser__", "kuvo_integration_other__"]) {
    const listed = await list(server + "vault_items");
    assert.equal(listed.status, 200, listed.text);
    assert.equal(listed.json.isError, true, `${server}vault_items stood for Kuvo's: ${listed.text}`);
    assert.match(listed.json.text, notCalling);
    const filled = await signIn(server + "browser_sign_in");
    assert.equal(filled.status, 403, `${server}browser_sign_in stood for Kuvo's`);
    assert.match(filled.json.message, notCalling);
  }
});

// Hold only replies from the other resident. The test clock controls delivery, never
// the local resident or its writes. No Vault reply is included in a failure message.
for (const lag of [2100, 30000, Infinity, "disconnect", "replacement"]) {
  const reconnect = typeof lag === "string";
  const name = reconnect ? `Vault reads activity again after a relay ${lag} loses the reply`
    : `Vault opens and saves while activity waits ${lag} ms for a peer`;
  test(name, { timeout: 120000 }, async t => {
    const { relayAddress, readJSON, openLine } = await import("./adapter.mjs");
    const fixture = await bench(t, { presenceEvents: reconnect });
    const main = await fixture.computer("Near");
    const other = await fixture.computer("Studio");
    const record = await main.start().ready();
    const near = main.connect(record);
    await added(near, "Local", secret);
    const invite = await near("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    const setup = (await near("GET", "kuvo/setup")).json;
    await until(() => fixture.leases.leaseFor(setup.setup), "lease");
    assert.equal((await other.join(invite.json.code)).code, 0);
    const far = other.connect(await other.start().ready());
    await until(async () => (await near("GET", "kuvo/computers")).json.computers.some(c =>
      !c.here && c.reach === "connected" && c.features?.includes("vault.activity-merged")), "joined", 30000);
    await until(async () => (await far("GET", VAULT, undefined, header)).json?.items?.length === 1, "first sync", 30000);
    await added(far, "Remote", privateSecret, true);
    if (reconnect) {
      // Make the separate Marketplace read ask Studio too. No credentials needed.
      const app = await near("POST", "kuvo/marketplace/apps/custom", {
        title: "Docs", url: "https://docs.example.test/mcp", auth: "token",
      }, header);
      assert.equal(app.status, 200);
      await until(async () => (await near("GET", "kuvo/marketplace/apps/docs/connections", undefined, header))
        .json?.computers?.some(c => c.name === "Studio" && c.state === "not-signed-in"), "integration not shared", 30000);
    }
    const identity = box => Buffer.from(readJSON(box.home + "/run/link.json").secret, "base64url");
    const address = box => relayAddress(identity(box));
    const packets = [];
    const release = fixture.relay.intercept(address(other), address(main), packet => { packets.push(packet); return true; });
    t.after(release);
    const route = "kuvo/settings/tabs/vault";
    const stream = await openLine(record, "", route + "/events", header, 85000);
    t.after(() => stream.close());
    const frames = stream.frames();
    const rows = tab => tab.sections[0].groups.flatMap(g => g.rows);
    const items = tab => rows(tab).find(r => r.id === "items");
    const hasRemote = tab => rows(tab).some(r => r.id === "activity" && r.items?.some(i => i.line?.includes("Studio")));
    const first = (await frames.next()).value;
    if (reconnect) assert.ok(rows(first).some(r => r.id === "tokens" && r.busy));
    assert.ok(items(first)?.items.some(i => i.title === "Local"), "first event has the local items");
    const add = items(first).add.menu.find(a => a.id === "add-key");
    assert.ok(add?.was, "Add is ready");
    const body = {was:add.was, values:{name:"New",value:privateSecret,who:"nobody",onlyHere:true}};
    const action = "kuvo/settings/vault/items/add-key";
    assert.equal((await near("POST", action + "/check", body, header)).json?.ready, true);
    assert.equal((await near("POST", action, body, header)).status, 200);
    const get = async () => (await near("GET", route, undefined, header)).json;
    const during = await get();
    assert.ok(items(during)?.items.some(i => i.title === "New"));
    assert.ok(!hasRemote(during));
    if (lag === Infinity) return;
    if (reconnect) {
      assert.ok(rows(during).some(r => r.title === "Activity on Studio" && r.busy));
      await until(() => packets.length > 0, "no response from Studio");
      // A new connection can take the same address before the old socket
      // closes. The relay reports a replacement without marking Studio away.
      if (lag === "replacement") fixture.relay.device(identity(other));
      const back = fixture.relay.disconnect(address(other));
      try {
        if (lag === "disconnect") {
          await until(async () => rows(await get()).some(r =>
            r.title === "Activity on Studio" && r.line?.includes("isn’t answering")), "Studio never went away", 30000);
        }
      } finally {
        release(); // Discard all old replies. Only a fresh query can succeed.
        back();
      }
    } else {
      await new Promise(done => setTimeout(done, lag));
      release();
      for (const packet of packets) fixture.relay.replay(packet);
    }
    for await (const frame of frames) {
      assert.ok(items(frame), "other parts stay usable");
      if (reconnect && rows(frame).some(r => r.id === "tokens")) continue;
      if (hasRemote(frame)) {
        assert.ok(hasRemote(await get()), "plain GET sees the completed read");
        return;
      }
    }
    assert.fail("no late activity");
  });
}

test("Vault opens and saves its place when just local activity fails", { timeout: 30000 }, async t => {
  const { appendFileSync, truncateSync, statSync } = await import("node:fs");
  const { join } = await import("node:path");
  const { computer } = await bench(t);
  const scratch = await computer("Local");
  const ask = scratch.connect(await scratch.start().ready());
  await added(ask, "Test", secret);
  const journal = join(scratch.home,"box","vault","activity.jsonl");
  const before = statSync(journal).size;
  appendFileSync(journal,"invalid fixture record\n");
  const read = async () => {
    const response = await ask("GET","kuvo/settings/tabs/vault",undefined,header);
    assert.equal(response.status,200);
    const rows = response.json.sections[0].groups.flatMap(group=>group.rows);
    const items=rows.find(row=>row.id==="items");
    assert.ok(items?.items.length && items.add?.menu?.length);
    return rows;
  };
  try {
    await until(async () => (await read()).some(row=>row.id.startsWith("activity-") && row.tone==="warning" && row.line?.includes("activity")), "activity reports its own failure");
  } finally {
    truncateSync(journal,before);
  }
  await until(async () => (await read()).some(row=>row.id==="activity" && row.items?.length), "plain GET receives the recovered detail");
});
