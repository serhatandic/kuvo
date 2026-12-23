// A bot's request for a Vault item reaches the person wherever they are: it's in the bell as the
// agents' asks are (Needs You, its notification), on every computer, until it's answered anywhere.
// Real residents; the engine and the relay are stand-ins, and the values are made up for the test.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { openLine, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { sessionOf } from "./engine.mjs";
import { providers, seedAcpSession } from "./acp.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const VAULT = "kuvo/vault";
const header = { "x-kuvo-from": "app" };
const BELL = "kuvo/setup/notices/events";

/** A bot, Scout, whose own conversation asks: its folder, its bot.json and its session. */
function scout(box) {
  const folder = path.join(box.home, "bots", "bot_scout");
  const directory = path.join(folder, "workspace");
  fs.mkdirSync(directory, { recursive: true });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_scout", name: "Scout", created: "2026-12-01T08:00:00Z" }));
  for (const [file, value] of [["directory", directory], ["session", "ses_scout"], ["MEMORY.md", ""]]) write(path.join(folder, file), value);
  const session = { ...sessionOf({ id: "ses_scout", title: "Scout", directory }), metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } };
  box.engine.sessions.push(session);
  seedAcpSession(box.home, session.id, providers.grok, { title: session.title, directory });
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
  const directory = path.join(box.home, "work");
  fs.mkdirSync(directory, { recursive: true });
  const session = { ...sessionOf({ id: "ses_limits", title: "Check the limits", directory }), metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } };
  box.engine.sessions.push(session);
  seedAcpSession(box.home, session.id, providers.grok, { title: session.title, directory });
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
