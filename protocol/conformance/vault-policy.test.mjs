// Real joined boxes and engine stand-ins, with disposable vault key stores.
// Pause is a setup decision; activity stays in each computer's own journal.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, until } from "./adapter.mjs";
import { sessionOf } from "./engine.mjs";

const VAULT = "kuvo/vault";
const header = { "x-kuvo-from": "app" };
const secret = "fixture-only-pause-policy-password";
const privateSecret = "fixture-only-local-policy-password";

async function added(ask, name, password, onlyHere = false) {
  const result = await ask("POST", VAULT + "/items", {
    kind: "login", name, sites: ["example.test"], values: { password }, onlyHere,
  }, header);
  assert.equal(result.status, 200, result.text);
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
function fill(ask, box, session, id, host, callID) {
  box.engine.messages.set(session.id, [{
    id: "msg_vault_policy",
    content: [{ type: "tool", name: "browser_sign_in", callID, state: { status: "running", input: { item: id } } }],
  }]);
  return ask("POST", VAULT + "/fill", {
    session: session.id, origin: `https://${host}`, purpose: "sign-in", item: id,
  }, header);
}

test("setup pauses follow an offline computer, resume only the chosen target, and activity is merged and bounded", {
  skip: boxBinary().typescript, timeout: 180000,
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
