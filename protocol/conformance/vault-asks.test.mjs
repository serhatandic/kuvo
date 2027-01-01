// A bot's request for a Vault item reaches the person wherever they are: it's in the bell as the
// agents' asks are (Needs You, its notification), on every computer, until it's answered anywhere.
// Real residents; the engine and the relay are stand-ins, and the values are made up for the test.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, relayAddress, until, write } from "./adapter.mjs";
import { joined, linkFile, starts } from "./vault-list-fixture.mjs";
import { readSetup } from "./setup-store.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { sessionOf } from "./engine.mjs";
import { providers, seedAcpSession, seedAgyAuth, standInAcp } from "./acp.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const VAULT = "kuvo/vault";
const header = { "x-kuvo-from": "app" };
const BELL = "kuvo/setup/notices/events";

/** A bot, Scout, whose own conversation asks: its folder, its bot.json and its session. */
function scout(box, provider = providers.agy) {
  const folder = path.join(box.home, "bots", "bot_scout");
  const directory = path.join(folder, "workspace");
  fs.mkdirSync(directory, { recursive: true });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_scout", name: "Scout", created: "2026-12-01T08:00:00Z" }));
  for (const [file, value] of [["directory", directory], ["session", "ses_scout"], ["MEMORY.md", ""]]) write(path.join(folder, file), value);
  const session = { ...sessionOf({ id: "ses_scout", title: "Scout", directory }), metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } };
  box.engine.sessions.push(session);
  seedAcpSession(box.home, session.id, provider, { title: session.title, directory });
  return session;
}

/** A conversation that's nobody's bot. */
function plainSession(box, provider = providers.agy) {
  const directory = path.join(box.home, "work");
  fs.mkdirSync(directory, { recursive: true });
  const session = { ...sessionOf({ id: "ses_limits", title: "Check the limits", directory }), metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } };
  box.engine.sessions.push(session);
  seedAcpSession(box.home, session.id, provider, { title: session.title, directory });
  return session;
}

/** The vault_ask call running in its conversation's turn, as the tool gate checks it. */
async function asking(box, session, args) {
  await box.agents.holdTurn(session.id, { name: "vault_ask", args, callId: "call_ask" });
}

/** The bell as a device following it now (its first frame), as `hide` asks. */
async function bell(record, hide = "") {
  const line = await openLine(record, hide ? `?hide=${hide}` : "", BELL, header, 20000);
  try {
    const first = await line.frames().next();
    assert.equal(first.done, false, "The bell's line ended before its first frame.");
    return first.value;
  } finally {
    line.close();
  }
}

const rowFor = (frame, request) => {
  const notice = frame.notices.find(entry => entry.notice.data?.request === request);
  return notice && { notice, row: frame.bell.find(row => row.id === notice.id) };
};

async function addKey(ask, name, value) {
  // A newly joined computer can be connected before the first Vault list is ready.
  const added = await until(async () => {
    const reply = await ask("POST", VAULT + "/items", { kind: "key", name, values: { value } }, header);
    return reply.status === 503 ? undefined : reply;
  }, "The Vault didn't become ready.", 30000, 500);
  assert.equal(added.status, 200, added.text);
  return added.json.item;
}

test("a bot's request for a Vault item is in the bell as Needs You, by name only, until it's answered", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const proc = box.start();
  const record = await proc.ready();
  const ask = box.connect(record);
  const secret = "fixture-" + randomBytes(18).toString("base64url");
  const item = await addKey(ask, "STAGING_TOKEN", secret);
  const args = { need: "the staging deploy token", why: "Deploy the release to staging.", kind: "api-key" };
  await asking(box, session, args);
  const waiting = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_ask", arguments: args });
  waiting.catch(() => {});
  const card = await until(async () => (await ask("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "Scout's request never arrived.");

  const found = await until(async () => rowFor(await bell(record), card.id), "Scout's request never reached the bell.", 20000);
  assert.equal(found.notice.notice.category, "question");
  assert.equal(found.notice.notice.data.session, session.id);
  assert.equal(found.notice.notice.data.analyticsKind, "ask");
  assert.equal(found.row.session, session.id);
  assert.equal(found.row.title, "Scout");
  assert.equal(found.row.detail, "Scout needs the staging deploy token: deploy the release to staging.");
  assert.equal(found.row.action?.id, "open");
  const shown = JSON.stringify(found);
  assert.ok(!shown.includes(secret) && !shown.includes(item.id), "the bell names what's asked for, never a value");
  // (Needs You counts it, and a device that shows Needs You nowhere leaves it out, as it does the agents' asks.)
  const counted = await bell(record);
  assert.equal(counted.bellCount, counted.bell.length);
  assert.ok(counted.bellCount >= 1);
  const hidden = await bell(record, "needsYou");
  assert.equal(rowFor(hidden, card.id)?.row, undefined);

  const route = `kuvo/sessions/${session.id}/asks`;
  const answered = await ask("POST", `${route}/${card.id}`, { answer: "once", item: item.id }, header);
  assert.equal(answered.status, 200, answered.text);
  assert.equal((await waiting).json.isError, false);
  await until(async () => !rowFor(await bell(record), card.id), "The answered request stayed in the bell.", 20000);
  // (Answered, it isn't offered again.)
  const again = await ask("POST", `${route}/${card.id}`, { answer: "once", item: item.id }, header);
  assert.equal(again.status, 404, again.text);
  assert.ok(!fs.readFileSync(path.join(box.home, "run/notices/told.json")).includes(secret), "the told notice holds no value");
  assert.ok(!proc.log().includes(secret), "the log holds no value");
  await box.agents.finishTurn(session.id);
});

test("an existing key stays optional while a bot waits for a new named key", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const old = await addKey(ask, "BOAT_API_KEY", randomBytes(18).toString("base64url"));
  const args = { kind: "api-key", name: "BOAT_SERVICE_KEY", need: "a new key", why: "Check limits." };
  await asking(box, session, args);
  const pending = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_ask", arguments: args });
  pending.catch(() => {});
  const route = `kuvo/sessions/${session.id}/asks`;
  const current = async () => (await ask("GET", route, undefined, header)).json?.asks?.find(card => card.kind === "vault");
  const card = await until(current, "Missing request");
  const posted = (await pending).json;
  assert.equal(posted.isError, false);
  assert.ok(posted.text.includes(card.id) && !posted.text.includes(old.name));
  assert.equal(card.posted, true);
  assert.equal(card.addApiKey?.name, args.name);
  assert.ok(card.choices.some(choice => choice.item === old.id));
  assert.ok(!card.keys?.return);
  assert.equal((await ask("POST", route + "/" + card.id, { answer: "once" }, header)).status, 400);
  const receipt = { session: session.id, ticket: "fixture-ticket" };
  const reply = body => ask("POST", VAULT + "/asks/" + card.id, { ...receipt, ...body }, header);
  assert.equal((await reply({ answer: "reserveKey" })).status, 200);
  const value = randomBytes(18).toString("base64url");
  const saved = await ask("POST", VAULT + "/items", {
    kind: "key", name: card.addApiKey.name, values: { value }, who: [], onlyHere: card.addApiKey.onlyHere, inlineKey: true,
  }, header);
  assert.equal(saved.status, 200);
  const { item, revision } = saved.json;
  assert.notEqual(item.id, old.id);
  assert.equal((await current())?.id, card.id);
  assert.equal((await reply({ answer: "allowKey", item: item.id, changed: item.changed, revision })).status, 200);
  await box.agents.finishTurn(session.id);
  const answer = await until(() => box.agents.prompts().find(prompt => prompt.includes(card.id) && prompt.includes(item.name)), "The saved item never reached the bot.", 30000);
  assert.ok(!answer.includes(old.name) && !answer.includes(value) && !proc.log().includes(value));
});

test("a request asked on one computer and answered from the app on another leaves both bells", {
  skip: !hasWire(), timeout: 180000,
}, async t => {
  const fixture = await bench(t, { agents: true });
  const studio = await fixture.computer("Studio");
  const studioProc = studio.start();
  const studioRecord = await studioProc.ready();
  const primary = studio.connect(studioRecord);
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => fixture.leases.leaseFor(setup.setup), "Studio never claimed its lease.", 30000);
  const lab = await fixture.computer("Lab");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const session = scout(lab);
  const labProc = lab.start();
  const labRecord = await labProc.ready();
  const there = lab.connect(labRecord);
  const labKey = (await there("GET", "kuvo/setup")).json.you.key;
  await until(async () => (await primary("GET", "kuvo/computers")).json?.computers?.some(row => row.key === labKey && row.reach === "connected"),
    "Studio never reached Lab.", 30000);
  const secret = "fixture-" + randomBytes(18).toString("base64url");
  const item = await addKey(there, "STAGING_TOKEN", secret);

  const args = { need: "the staging deploy token", why: "Deploy the release to staging.", kind: "api-key" };
  await asking(lab, session, args);
  const waiting = there("POST", VAULT + "/tools", { session: session.id, name: "vault_ask", arguments: args });
  waiting.catch(() => {});
  const card = await until(async () => (await there("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "Scout's request never arrived.");
  // In Lab's bell, and in Studio's, named as Lab's.
  for (const [record, name] of [[labRecord, "Lab"], [studioRecord, "Studio"]]) {
    const found = await until(async () => rowFor(await bell(record), card.id), `Scout's request never reached ${name}'s bell.`, 30000);
    assert.equal(found.row.computer, labKey);
    assert.equal(found.row.session, session.id);
    assert.ok(!JSON.stringify(found).includes(secret));
  }

  // The app on Studio, paired there, answers on Lab's card (as it reaches every computer).
  const desktop = await relayDesktop(t, fixture.relay, lab, there, Buffer.alloc(32, 73), 457, "Studio desktop", { pairOn: primary });
  const route = `kuvo/sessions/${session.id}/asks/${card.id}`;
  const answered = await desktop.ask("POST", route, { answer: "once", item: item.id });
  assert.equal(answered.status, 200, JSON.stringify(answered.json));
  assert.equal((await waiting).json.isError, false);
  for (const [record, name] of [[labRecord, "Lab"], [studioRecord, "Studio"]]) {
    await until(async () => !rowFor(await bell(record), card.id), `The answered request stayed in ${name}'s bell.`, 30000);
  }
  // Answered once, it's offered nowhere again: a second answer is told it's no longer waiting.
  const again = await desktop.ask("POST", route, { answer: "once", item: item.id });
  assert.equal(again.status, 404, JSON.stringify(again.json));
  assert.deepEqual((await there("GET", `kuvo/sessions/${session.id}/asks`, undefined, header)).json.asks, []);
  for (const proc of [studioProc, labProc]) assert.ok(!proc.log().includes(secret), "no log holds the value");
  await lab.agents.finishTurn(session.id);
});

test("a bot's overnight Vault request survives restart, can be answered, and wakes the bot", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const first = box.start();
  const ask = box.connect(await first.ready());
  const item = await addKey(ask, "STAGING_TOKEN", "fixture-overnight");
  const args = { need: "the overnight token", why: "Finish the pending task.", kind: "api-key" };
  await asking(box, session, args);
  const pending = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_ask", arguments: args });
  pending.catch(() => {});
  const card = await until(async () => (await ask("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "The request never arrived.");
  const posted = (await pending).json;
  assert.ok(!posted.isError && posted.text.includes(card.id));
  const counts = async () => (await ask("GET", "kuvo/waiting", undefined, header)).json;
  assert.equal((await counts()).bots, 0, "a working bot is not waiting for its answer");
  await box.agents.finishTurn(session.id);
  await until(async () => (await counts()).bots === 1, "A stopped bot with a Vault request should need an answer.", 20000);
  await first.stop();
  const record = await box.start().ready();
  const resumed = box.connect(record);
  const restored = (await resumed("GET", VAULT + "/asks", undefined, header)).json.asks;
  assert.equal(restored[0].id, card.id);
  assert.equal(restored[0].at, card.at);
  await until(async () => rowFor(await bell(record), card.id)?.row, "The restored request wasn't in the bell.");
  const answer = await resumed("POST", `kuvo/sessions/${session.id}/asks/${card.id}`, { answer: "once", item: item.id }, header);
  assert.equal(answer.status, 200, answer.text);
  await until(() => box.agents.prompts().some(prompt => prompt.includes(card.id) && prompt.includes("STAGING_TOKEN")), "The answer never reached the bot.", 30000);
  assert.ok(!box.agents.prompts().some(prompt => prompt.includes("fixture-overnight")));
  // Its answered card is in the chat by the item's name, and the words for the agent aren't shown as the person's.
  const kept = await until(async () => {
    const page = (await resumed("GET", `kuvo/agents/api/session/${session.id}/message?limit=50`, undefined, header)).json?.data ?? [];
    return page.map(row => row.metadata?.kuvo).find(marks => marks?.proposal?.kind === "vault");
  }, "The answered request left nothing in the chat.");
  assert.equal(kept.note.from, "Your answer");
  assert.equal(kept.proposal.title, "STAGING_TOKEN");
  assert.match(kept.proposal.words, /^You gave it to .+, this once\.$/);
  assert.ok(!JSON.stringify(kept).includes("fixture-overnight"));
  await until(async () => !rowFor(await bell(record), card.id), "Answered request stayed in the bell.");
});

test("a bot can withdraw its own open Vault request", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const record = await box.start().ready();
  const ask = box.connect(record);
  const args = { need: "a token", why: "A task that may be cancelled." };
  await asking(box, session, args);
  const pending = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_ask", arguments: args });
  pending.catch(() => {});
  const card = await until(async () => (await ask("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "The request never arrived.");
  await box.agents.finishTurn(session.id);
  const withdraw = { id: card.id };
  await box.agents.holdTurn(session.id, { name: "vault_withdraw", args: withdraw });
  const answer = await ask("POST", VAULT + "/tools", { session: session.id, name: "vault_withdraw", arguments: withdraw });
  assert.equal(answer.json.isError, false, answer.text);
  assert.match(answer.json.text, /withdrawn/);
  assert.deepEqual((await ask("GET", VAULT + "/asks", undefined, header)).json.asks, []);
  await until(async () => !rowFor(await bell(record), card.id), "Withdrawn request stayed in the bell.");
  await box.agents.finishTurn(session.id);
  const rows = await box.agents.rows(record, session.id);
  assert.equal(rows.filter(row => row.type === "system" && row.text === "Taken back").length, 1);
});

test("the step that used a Vault item says what the person allowed", { timeout: 60000, skip: process.platform === "win32" }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const ask = box.connect(await box.start().ready());
  const added = await ask("POST", VAULT + "/items", { kind: "key", name: "STEP_KEY", values: { value: "fixture-step-" + randomBytes(12).toString("base64url") }, who: [] }, header);
  assert.equal(added.status, 200, added.text);
  const args = { command: "true", variables: { KEY: "STEP_KEY" }, why: "Check the key." };
  await box.agents.holdTurn(session.id, { name: "vault_run", args, callId: "call_step" });
  const pending = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_run", arguments: args });
  const card = await until(async () => (await ask("GET", `kuvo/sessions/${session.id}/asks`, undefined, header)).json?.asks?.[0], "The command permission didn't arrive.");
  assert.equal((await ask("POST", `kuvo/sessions/${session.id}/asks/${card.id}`, { answer: "once" }, header)).status, 200);
  assert.equal((await pending).json.isError, false);
  await box.agents.finishTurn(session.id);
  const step = await until(async () => {
    const page = (await ask("GET", `kuvo/agents/api/session/${session.id}/message?limit=50`, undefined, header)).json?.data ?? [];
    return page.flatMap(row => row.content ?? []).find(part => part.type === "tool" && part.youAnswered);
  }, "The step doesn't say what was allowed.", 15000);
  assert.equal(step.youAnswered, "You allowed it once");
});

test("a late Vault command permission lets the bot repeat just that invocation once", { timeout: 120000, skip: process.platform === "win32" }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = scout(box);
  const first = box.start();
  const ask = box.connect(await first.ready());
  const secret = "fixture-command-" + randomBytes(12).toString("base64url");
  const added = await ask("POST", VAULT + "/items", { kind: "key", name: "COMMAND_KEY", values: { value: secret }, who: [] }, header);
  assert.equal(added.status, 200, added.text);
  const args = { command: 'printf "%s" "$KEY"', variables: { KEY: "COMMAND_KEY" }, why: "Verify the staged configuration." };
  await box.agents.holdTurn(session.id, { name: "vault_run", args });
  const pending = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_run", arguments: args });
  pending.catch(() => {});
  const card = await until(async () => (await ask("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "The command permission didn't arrive.");
  assert.equal(card.kind, "use");
  await box.agents.finishTurn(session.id);
  await first.stop();
  const record = await box.start().ready();
  const resumed = box.connect(record);
  const restored = (await resumed("GET", VAULT + "/asks", undefined, header)).json.asks[0];
  assert.equal(restored.id, card.id);
  assert.equal(restored.detached, true);
  const response = await resumed("POST", `kuvo/sessions/${session.id}/asks/${card.id}`, { answer: "once" }, header);
  assert.equal(response.status, 200, response.text);
  await until(() => box.agents.prompts().some(prompt => prompt.includes(card.id) && prompt.includes("Repeat the identical invocation")), "The approval didn't reach the bot.", 30000);
  const run = async args => {
    await box.agents.holdTurn(session.id, { name: "vault_run", args });
    return resumed("POST", VAULT + "/tools", { session: session.id, name: "vault_run", arguments: args });
  };
  const ran = await run(args);
  assert.equal(ran.json.isError, false, ran.text);
  assert.ok(ran.json.text.includes("[vault: COMMAND_KEY]") && !ran.json.text.includes(secret));
  assert.deepEqual((await resumed("GET", VAULT + "/asks", undefined, header)).json.asks, []);
  await box.agents.finishTurn(session.id);
  const again = run(args);
  again.catch(() => {});
  const next = await until(async () => (await resumed("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "The consumed one-use permission was reused.");
  assert.notEqual(next.id, card.id);
  assert.equal((await resumed("POST", VAULT + "/asks/" + next.id, { answer: "no" }, header)).status, 200);
  assert.match((await again).json.text, /didn't let you use/);
  await box.agents.finishTurn(session.id);
});

test("a session goes on after a minute without an answer, and the late yes wakes it to repeat the command", { timeout: 90000, skip: process.platform === "win32" }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  const session = plainSession(box);
  const ask = box.connect(await box.start(undefined, { KUVO_TEST_VAULT_PATIENCE_MS: "2000" }).ready());
  const added = await ask("POST", VAULT + "/items", { kind: "key", name: "LIMITS_KEY", values: { value: "fixture-limits-" + randomBytes(12).toString("base64url") }, who: [] }, header);
  assert.equal(added.status, 200, added.text);
  const args = { command: "echo checked", variables: { KEY: "LIMITS_KEY" }, why: "Read the current limits." };
  const cards = async () => (await ask("GET", `kuvo/sessions/${session.id}/asks`, undefined, header)).json.asks;
  const run = async callId => {
    await box.agents.holdTurn(session.id, { name: "vault_run", args, callId });
    return ask("POST", VAULT + "/tools", { session: session.id, name: "vault_run", arguments: args });
  };

  const waiting = run("call_first");
  const card = await until(async () => (await cards())[0], "The command permission didn't arrive.");
  assert.equal(card.shown.waits, true);
  const open = (await waiting).json;
  assert.equal(open.isError, false, open.text);
  assert.ok(open.text.startsWith("Asked the user") && open.text.includes(card.id), open.text);
  const [left] = await cards();
  assert.deepEqual([left.id, left.posted, left.shown.waits], [card.id, true, false]);
  await box.agents.finishTurn(session.id);
  // Its agent had nothing else to do: now the person is what it waits for.
  await until(async () => (await cards())[0].shown.waits, "The card never said that work waits for it.");
  const needs = async () => (await ask("GET", "kuvo/sessions/list", undefined, header)).json.needsYou.map(each => each.session);
  await until(async () => (await needs()).includes(session.id), "The session isn't among what needs the person.");

  assert.equal((await ask("POST", `kuvo/sessions/${session.id}/asks/${card.id}`, { answer: "once" }, header)).status, 200);
  await until(() => box.agents.prompts().some(prompt => prompt.includes(card.id) && prompt.includes("Repeat the identical invocation")), "The yes didn't wake the session.", 20000);
  assert.deepEqual(await cards(), []);
  const ran = (await run("call_again")).json;
  assert.ok(!ran.isError && ran.text.includes("checked"), ran.text);
  await box.agents.finishTurn(session.id);

  // One nobody answered goes with its conversation.
  assert.ok((await run("call_last")).json.text.startsWith("Asked the user"));
  await box.agents.finishTurn(session.id);
  const kept = async () => (await ask("GET", VAULT + "/asks", undefined, header)).json.asks;
  assert.equal((await kept()).length, 1);
  assert.equal((await ask("DELETE", `kuvo/sessions/${session.id}`, {}, header)).status, 200);
  await until(async () => (await kept()).length === 0, "A deleted conversation's request stayed.", 10000);
});

// An agent asks for something to be saved, its turn ends, and the person answers later. The app writes
// only to its own computer's Vault, even where the conversation, and so the request, is another's.
for (const outcome of ["renamed after a restart", "declined", "kept beside the old one", "replaced from another computer"]) {
  test("a request to save is answered after the turn and gives nobody access: " + outcome, { timeout: 150000 }, async t => {
    const fixture = await bench(t, { agents: true });
    const [renamed, declined, , replaced] = ["renamed", "declined", "kept", "replaced"].map(word => outcome.startsWith(word));
    const taken = !renamed && !declined;
    const box = await fixture.computer("Studio");
    const session = renamed ? plainSession(box, providers.agy) : scout(box);
    standInAcp(box.agents.root, ["agy"]);
    seedAgyAuth(box.home);
    let proc = box.start();
    let record = await proc.ready();
    let ask = box.connect(record);
    const boxes = [proc];
    const args = { kind: "api-key", name: "STAGING_API_KEY", need: "the staging server's API key", why: "The nightly deploy uses it." };
    const old = randomBytes(18).toString("hex");
    const existing = taken ? await addKey(ask, args.name, old) : undefined;
    const vault = async (from = ask) => (await from("GET", VAULT, undefined, header)).json;
    if (taken) assert.ok((await vault()).grants.some(grant => grant.item === existing.id), "Bots may use the old one.");
    let local = ask;
    let peer;
    if (replaced) {
      const setup = (await ask("GET", "kuvo/setup")).json;
      const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
      assert.equal(invite.status, 201);
      await until(() => fixture.leases.leaseFor(setup.setup), "No lease.", 30000);
      const lab = await fixture.computer("Lab");
      assert.equal((await lab.join(invite.json.code)).code, 0);
      boxes.push(peer = lab.start());
      local = lab.connect(await peer.ready());
      await until(async () => (await local("GET", "kuvo/computers")).json.computers.some(c =>
        c.key === setup.you.key && c.features?.includes("vault.request-save") && c.reach === "connected"),
        "Main didn't advertise save support.", 30000);
      await until(async () => (await vault(local))?.items?.some(i => i.id === existing.id), "No existing item on Lab.", 30000);
    }
    const desktop = replaced && hasWire()
      ? await relayDesktop(t, fixture.relay, box, ask, Buffer.alloc(32, 53), 921, "Lab desktop", { pairOn: local })
      : undefined;
    const owner = (...call) => (desktop ? desktop.ask : ask)(...call);
    const tool = "vault_ask_to_save";
    await box.agents.holdTurn(session.id, { name: tool, args, callId: "call_save" });
    const posted = await ask("POST", VAULT + "/tools", { session: session.id, name: tool, arguments: args });
    assert.equal(posted.status, 200, posted.text);
    assert.equal(posted.json.isError, false, posted.text);
    const route = "kuvo/sessions/" + session.id + "/asks";
    const shown = async () => (await owner("GET", route, undefined, header)).json.asks.find(c => c.kind === "vault");
    const card = await shown();
    assert.ok(card?.posted && posted.json.text.includes(card.id));
    assert.equal(card.saveItem.form.name, args.name);
    assert.equal(card.saveItem.kind, args.kind);
    assert.ok(card.shown.title.includes(args.need));
    assert.equal(card.shown.why, args.why);
    assert.ok(!card.addApiKey && !card.addItem && card.choices.every(c => c.answer === "reject"));
    assert.equal(Boolean(card.saveConflict), taken);
    assert.ok(!(await ask("GET", VAULT + "/asks", undefined, header)).json.asks.some(a => a.id === card.id), "An older Vault page would offer to give an item for it.");
    const noticed = await until(async () => rowFor(await bell(record), card.id), "It never reached the bell.", 20000);
    assert.ok(noticed.row.detail.includes(args.need));
    await box.agents.finishTurn(session.id);
    if (renamed) {
      await proc.stop();
      boxes.push(proc = box.start());
      record = await proc.ready();
      ask = local = box.connect(record);
      assert.deepEqual((await shown()).saveItem, card.saveItem, "The card changed with the restart.");
    }
    const told = words => until(() => box.agents.prompts().find(p => p.includes(card.id) && p.includes(words)), "The agent never heard: " + words, 30000);
    const receipt = body => owner("POST", VAULT + "/asks/" + card.id, { session: session.id, ticket: "fixture", ...body }, header);
    assert.ok((await receipt({ answer: "reserveKey" })).status >= 400);
    if (declined) {
      assert.equal((await ask("POST", route + "/" + card.id, { answer: "reject" }, header)).status, 200);
      await told("chose not to save it");
      assert.equal((await vault()).items.length, 0);
      return;
    }
    const name = replaced ? args.name : taken ? card.saveConflict.copy : "Deploy key";
    if (taken) {
      assert.equal((await receipt({ answer: "reserveSave", name: args.name })).status, 409);
      assert.ok((await receipt({ answer: "once", item: existing.id })).status >= 400);
    }
    const replaceSaved = replaced ? card.saveConflict.replace : undefined;
    assert.equal((await receipt({ answer: "reserveSave", name, replaceSaved })).status, 200);
    const value = randomBytes(32).toString("hex");
    const result = await local("POST", VAULT + "/items", {
      kind: "key", name, values: { value }, who: [], inlineKey: true, replaceSaved,
    }, header);
    assert.equal(result.status, 200, result.text);
    const { item, revision } = result.json;
    if (taken) assert.equal(item.id === existing.id, replaced);
    const done = await until(async () => {
      const r = await receipt({ answer: "saved", item: item.id, changed: item.changed, revision });
      return r.status === 425 ? undefined : r;
    }, "Waiting for the private copy.", 30000);
    assert.equal(done.status, 200, done.text);
    assert.ok((await told("saved it in the Vault")).includes(name));
    for (const from of new Set([ask, local])) {
      const listing = await vault(from);
      assert.ok(listing.items.some(i => i.id === item.id && i.name === name));
      assert.equal(listing.items.length, taken && !replaced ? 2 : 1);
      assert.ok(!listing.grants.some(g => g.item === item.id), "Somebody may use it.");
      // (What was there before and stays keeps its access.)
      if (taken && !replaced) assert.ok(listing.grants.some(g => g.item === existing.id));
    }
    // Nor can the agent that asked: using it is another request.
    const run = { command: "true", variables: { KEY: name }, why: "Try it." };
    await box.agents.holdTurn(session.id, { name: "vault_run", args: run, callId: "call_try" });
    const trying = ask("POST", VAULT + "/tools", { session: session.id, name: "vault_run", arguments: run });
    trying.catch(() => {});
    const use = await until(async () => (await ask("GET", VAULT + "/asks", undefined, header)).json?.asks?.[0], "It could use what it only asked to save.");
    assert.equal(use.kind, "use");
    assert.equal((await ask("POST", VAULT + "/asks/" + use.id, { answer: "no" }, header)).status, 200);
    const tried = await trying;
    assert.match(tried.json.text, /didn't let you use/);
    await box.agents.finishTurn(session.id);
    // Its answered card stays in the chat, by its name.
    const kept = await until(async () => (await box.agents.rows(record, session.id)).map(row => row.metadata?.kuvo?.proposal).find(p => p?.kind === "vault"), "Nothing of it stayed in the chat.", 20000);
    assert.equal(kept.title, name);
    // (The box writes meanwhile: a file it was still writing is gone once it has taken its own name.)
    const files = fs.readdirSync(path.join(box.home, "run"), { recursive: true, withFileTypes: true }).filter(entry => entry.isFile()).map(entry => {
      try { return fs.readFileSync(path.join(entry.parentPath, entry.name), "utf8"); }
      catch (error) { if (error.code === "ENOENT" && entry.name.startsWith(".kuvo-write-")) return ""; throw error; }
    });
    const transcript = await box.agents.rows(record, session.id);
    for (const text of [JSON.stringify([posted.json, card, noticed, result.json, done.json, tried.json, box.agents.prompts(), transcript, await bell(record)]),
      ...boxes.map(each => each.log()), ...files]) {
      assert.ok(!text.includes(value) && !text.includes(old), "A value left the Vault.");
    }
  });
}

test("my_asks cannot withdraw an Always waiting for the main computer, even after restart", { timeout: 150000 }, async t => {
  const fixture = await bench(t, { agents: true });
  let session;
  const [main, desk] = await joined({ ...fixture, computer: async name => {
    const machine = await fixture.computer(name);
    if (name === "Lab") session = scout(machine).id;
    return machine;
  } });
  const item = await addKey(main.ask, "FIXTURE", "test-only");
  await until(async () => (await desk.ask("GET", VAULT, undefined, header)).json?.items?.some(row => row.id === item.id),
    "The copy didn't arrive.", 30000);
  const tool = async (ask, name, args) => {
    await desk.computer.agents.holdTurn(session, { name, args });
    const route = name.startsWith("vault_") ? VAULT + "/tools" : "kuvo/agent-tools";
    const reply = await ask("POST", route, { session, name, arguments: args });
    await desk.computer.agents.finishTurn(session);
    return reply.json;
  };
  const asked = await tool(desk.ask, "vault_ask", { need: "the test key", kind: "api-key", why: "Test." });
  assert.equal(asked.isError, false, asked.text);
  const pathTo = "kuvo/sessions/" + session + "/asks";
  const [card] = (await desk.ask("GET", pathTo, undefined, header)).json.asks;
  const allowed = async () => (await main.ask("GET", VAULT + "/grants", undefined, header)).json.grants
    .some(row => row.item === item.id && row.who.bot === "bot_scout" && row.how === "own");
  const address = each => relayAddress(Buffer.from(readSetup(linkFile(each)).secret, "base64url"));
  const release = fixture.relay.intercept(address(desk), address(main), () => true);
  try {
    const answer = await desk.ask("POST", pathTo + "/" + card.id, { answer: "always", item: item.id }, header, 60000);
    assert.equal(answer.status, 503, answer.text);
    const intents = path.join(desk.computer.home, "box/vault/grant-intents-v1");
    assert.ok(fs.readdirSync(intents).some(name => name.length === 22));
    assert.ok(!await allowed());
    const withdraw = ask => tool(ask, "my_asks", { id: card.id, why: "No longer needed." });
    const first = await withdraw(desk.ask);
    assert.equal(first.isError, true, first.text);
    assert.match(first.text, /answer/i);
    await desk.process.stop();
    const next = await starts(desk.computer);
    assert.equal((await withdraw(next.ask)).isError, true);
    assert.equal((await tool(next.ask, "vault_withdraw", { id: card.id })).isError, true);
    assert.deepEqual((await next.ask("GET", pathTo, undefined, header)).json.asks, []);
  } finally {
    release();
  }
  await until(allowed, "The user's saved grant never reached the main.", 60000);
});

// Pair before either starts, so a released resident can run as either computer.
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
for (const older of ["neither", "viewer", "asker"]) {
  test(`my_asks clears both bells and defeats a late approval (previous release on ${older})`, {
    skip: older !== "neither" && !previous, timeout: 150000,
  }, async t => {
    const fixture = await bench(t, { agents: true });
    const studio = await fixture.computer("Studio", older === "viewer" ? boxBinary(previous) : undefined);
    const lab = await fixture.computer("Lab", older === "asker" ? boxBinary(previous) : undefined);
    const { main, member } = seedPeerSetup(studio.home, fixture.relay.url, 1);
    seedPeerSetup(lab.home, fixture.relay.url, 2);
    const session = scout(lab).id;
    const [studioRecord, record] = await Promise.all([studio.start().ready(), lab.start().ready()]);
    const here = lab.connect(record);
    const there = studio.connect(studioRecord);
    const peer = `kuvo/peer-session/${member.key}/${session}`;
    await until(async () => (await here("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === main.key && row.reach === "connected"), "No connection.", 30000);
    const call = async (name, args) => {
      await lab.agents.holdTurn(session, { name, args });
      const path = name.startsWith("vault_") ? VAULT + "/tools" : "kuvo/agent-tools";
      const response = await here("POST", path, { name, arguments: args, session });
      assert.equal(response.status, 200, response.text);
      assert.equal(response.json.isError, false, response.text);
      await lab.agents.finishTurn(session);
      return response.json.text;
    };
    const cards = `kuvo/sessions/${session}/asks`;
    const item = await addKey(here, "TEST_ITEM", "fixture-only");
    await until(async () => (await there("GET", peer + "/asks", undefined, header)).status === 200, "No remote session.");
    const events = await openLine(studioRecord, "", peer + "/asks/events", header, 45000);
    t.after(() => events.close());
    const stream = events.frames();
    assert.deepEqual((await stream.next()).value.asks, []);
    for (const name of ["vault_ask", "vault_ask_to_save"]) {
      await call(name, { need: "the test key", why: "Check a fixture.", name: "TEST", kind: "api-key" });
      const [card] = (await here("GET", cards, undefined, header)).json.asks;
      assert.ok(card?.id);
      assert.equal((await stream.next()).value.asks[0].id, card.id);
      for (const listener of [record, studioRecord]) {
        await until(async () => rowFor(await bell(listener), card.id)?.row, "No live notice.", 30000);
      }
      if (older === "asker") {
        await call("vault_withdraw", { id: card.id });
      } else {
        assert.ok((await call("my_asks", {})).includes(card.id));
        const args = { id: card.id, why: "The fixture is gone." };
        const unverified = await here("POST", "kuvo/agent-tools", { name: "my_asks", arguments: args, session });
        assert.equal(unverified.json.isError, true);
        await call("my_asks", args);
      }
      // The same card can say whether its turn is waiting as each tool
      // starts and finishes. Follow those updates to its removal.
      let update;
      do {
        update = (await stream.next()).value.asks;
        if (update.length) assert.deepEqual(update.map(row => row.id), [card.id]);
      } while (update.length);
      for (const listener of [record, studioRecord]) {
        await until(async () => !rowFor(await bell(listener), card.id), "The closed request stayed in the bell.", 30000);
      }
      assert.deepEqual((await here("GET", cards, undefined, header)).json.asks, []);
      assert.equal((await here("POST", cards + "/" + card.id, { answer: "once", item: item.id }, header)).status, 404);
      if (older !== "asker") {
        const view = await there("GET", peer + "/messages?limit=20", undefined, header);
        assert.equal(view.status, 200, view.text);
        assert.ok(view.json.data.some(row => row.type === "system" && row.text === "Taken back · The fixture is gone."));
      }
      assert.ok(!lab.agents.prompts().some(text => text.includes("[The user answered]")));
    }
  });
}
