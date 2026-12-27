// Real residents, conversation storage and queues. Only the coding agent, its sign-ins
// and the relay are scripted. No provider or account is contacted.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, readJSON, request, until, write } from "./adapter.mjs";
import { provider, scriptedCodex, seedCodexAuth } from "./codex.mjs";
import { savedQueue, saveQueue } from "./line.mjs";

const headers = { "x-kuvo-from": "app" };
const read = async (box, route, body, status = 200) => {
  const answer = await request(box.listener, body ? "POST" : "GET", "kuvo/" + route, body, headers, 30000);
  assert.equal(answer.status, status, answer.text);
  return answer.json;
};
const queue = (box, id) => read(box, "sessions/" + id + "/queue?items=1");
const listing = (box, id, count) => until(async () => {
  const q = await queue(box, id);
  return q.items?.length === count && q;
}, () => "The queue did not settle for " + id + "\n" + box.log(), 20000);
const send = (box, id, words) => read(box, "sessions/" + id + "/send", { id: "msg_" + words, words, delivery: "steer" });
const state = async (box, id) => (await read(box, "sessions/models?sessions=" + id)).sessions[id];
const signIn = (box, email = "work@example.test") => seedCodexAuth(box.env.CODEX_HOME, {type:"chatgpt", email, planType:"pro"});

test("the sign-in for one account releases all its conversations in order across a restart", { timeout: 90000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const [one, two, other] = ["ses_signOne", "ses_signTwo", "ses_otherAccount"];
  for (const id of [one, two, other]) box.seed(id);
  const file = path.join(box.home, "agents/sessions", other, "session.json");
  const row = readJSON(file);
  row.model.providerID = provider + "@work";
  write(file, JSON.stringify(row));
  write(path.join(box.home, "agents/accounts.json"), JSON.stringify([{formatVersion:1},{kind:"codex",id:"work",label:"Work"}]));
  write(path.join(box.home, "agents/codex/accounts/work", "fixture"), "empty");
  await box.start();
  const before = await until(async () => (await state(box, one)) || false, "No model reading");
  assert.equal(before.missing, "signIn", JSON.stringify(before));
  assert.equal(before.needs?.account.id, provider, JSON.stringify(before));
  assert.equal(before.needs.first, "signIn");
  assert.equal(before.needs.side, "agents");
  assert.equal(before.needs.why, "never");
  for (const [id, words] of [[one,"First"],[one,"Second"],[two,"Third"],[other,"Fourth"]]) {
    assert.equal((await send(box, id, words)).waits, true);
  }
  const waiting = await listing(box, one, 2);
  assert.equal(waiting.needs.account.id, provider);
  assert.deepEqual(waiting.items.map(i => i.words), ["First", "Second"]);
  for (const item of waiting.items) {
    assert.equal(item.shownIn, "conversation");
    assert.ok(item.deliveryLine.includes("Codex"));
    for (const offer of Object.values(item.actions)) {
      assert.deepEqual(offer.menu.map(action => action.id), ["edit", "remove"]);
      assert.equal(offer.go, undefined);
    }
  }
  assert.equal((await queue(box, other)).needs.account.id, provider + "@work");
  assert.equal(box.sent("turn/start").length, 0);
  await box.stop();
  assert.equal(savedQueue(box.home, one).heldBy, "signIn");
  await box.start();
  await until(async () => (await queue(box, one)).needs?.why === "never", "The account has not been checked again");
  signIn(box);
  await box.idles(one, 2);
  await box.idles(two, 1);
  assert.deepEqual((await box.rows(one)).filter(r => r.type === "user").map(r => r.text), ["First", "Second"]);
  assert.equal((await listing(box, other, 1)).items.length, 1);
  assert.equal(box.sent("turn/start").length, 3);
});

test("beta 105 reads a held queue, keeps the messages, and a later box can take it back", {
  timeout: 90000, skip: !process.env.KUVO_LEAD_BIN && "Supply beta 105 as KUVO_LEAD_BIN",
}, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const old = boxBinary(process.env.KUVO_LEAD_BIN);
  const id = "ses_signRollback";
  box.seed(id);
  await box.start(old);
  assert.equal((await state(box, id)).missing, "signIn");
  await box.stop();
  await box.start();
  await send(box, id, "Saved");
  await box.stop();
  await box.start(old);
  const was = await listing(box, id, 1);
  assert.equal(was.paused, true);
  assert.equal(was.items[0].words, "Saved");
  assert.ok(was.bar.idle.go);
  await box.stop();
  assert.equal(savedQueue(box.home, id).signInStop.account.id, provider);
  signIn(box);
  await box.start();
  await box.idles(id);
  assert.equal(box.sent("turn/start").length, 1);
});

test("a send during sign-in stays behind the accepted messages and retries keep their places", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const id = "ses_signArrival";
  box.seed(id);
  await box.start();
  const offer = words => read(box, "sessions/" + id + "/send", { id:"msg_" + words, words, delivery:"queue" });
  const first = await offer("First");
  assert.equal(first.waits, true);
  assert.equal((await offer("Second")).waits, true);
  await offer("First");
  assert.deepEqual((await listing(box, id, 2)).items.map(item => item.words), ["First", "Second"]);
  const last = offer("Arriving");
  signIn(box);
  await last;
  const rows = await box.idles(id, 3);
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["First", "Second", "Arriving"]);
  assert.equal(box.sent("turn/start").length, 3);
});

test("Stop keeps a message for the person when the account signs in", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const id = "ses_signStopped";
  box.seed(id);
  await box.start();
  await send(box, id, "Stopped");
  await read(box, "sessions/" + id + "/stop", {});
  signIn(box);
  await until(async () => (await state(box, id))?.runs, "The account never signed in", 20000);
  const kept = await listing(box, id, 1);
  assert.equal(kept.paused, true);
  assert.equal(kept.needs, undefined);
  assert.equal(box.sent("turn/start").length, 0);
});

test("a sign-in does not send deleted or week-old work", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const old = "ses_weekOld", gone = "ses_deleted", current = "ses_today";
  for (const id of [old, gone, current]) box.seed(id);
  await box.start();
  for (const [id, text] of [[old, "LastWeek"], [gone, "Removed"], [current, "Today"]]) {
    assert.equal((await send(box, id, text)).waits, true);
  }
  const deleted = await request(box.listener, "DELETE", "kuvo/sessions/" + gone, {}, headers);
  assert.equal(deleted.status, 200, deleted.text);
  await box.stop();
  const saved = savedQueue(box.home, old);
  saved.waiting[0].at = Date.now() - 8 * 24 * 3600000;
  saveQueue(box.home, old, saved);
  signIn(box);
  await box.start();
  await box.idles(current);
  await until(() => savedQueue(box.home, old)?.heldBy === "age", "Last week's message was not paused", 20000);
  const held = await listing(box, old, 1);
  assert.equal(held.paused, true);
  assert.equal(held.needs, undefined);
  assert.equal(held.items[0].words, "LastWeek");
  assert.equal(box.sent("turn/start").length, 1);
  assert.equal(fs.existsSync(path.join(box.home, "agents/sessions", gone, "session.json")), false);
});

test("an unknown conversation starts no sign-in or model request", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  await box.start();
  const target = { for: "ses_noSuchSession" };
  await read(box, "sign-in/start?integration=codex-cli&agents=1", { methodID:"chatgpt", ...target }, 404);
  await read(box, "sign-in/action?integration=demo", { action:"addKey", key:"fixture", ...target }, 404);
  await read(box, "free-model", target, 404);
  assert.equal(box.sent("account/login/start").length, 0);
});

for (const via of ["key", "page"]) test("another plan by " + via + " takes over only the named conversation without an open app", { timeout: 90000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const id = "ses_anotherPlan";
  box.seed(id);
  const file = path.join(box.home, "agents/sessions", id, "session.json");
  const row = readJSON(file);
  row.model.providerID = "claude-code";
  write(file, JSON.stringify(row));
  await box.start();
  assert.equal((await send(box, id, "WaitForPlan")).waits, true);
  const query = "?integration=codex-cli&agents=1";
  if (via === "key") {
    await read(box, "sign-in/action" + query, { action:"addKey", for:id, key:"sk-fixture" });
  } else {
    await read(box, "sign-in/start" + query, { methodID:"chatgpt", for:id });
    box.go("codex-login-complete");
  }
  await box.idles(id);
  assert.equal((await state(box, id)).model.providerID, provider);
  assert.equal(box.sent("turn/start").length, 1);
});

import { result, scriptedClaude } from "./claude.mjs";
import { seedClaudeAuth } from "./stand-ins/claude-stand-in.mjs";

test("a rejected sign-in stops a turn again after one continuation", { timeout: 90000 }, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_endedTwice";
  box.seed(id);
  const failure = [
    { type:"assistant", error:"authentication_failed", message:{ id:"auth", role:"assistant", content:[{type:"text", text:"Sign in again."}] } },
    result(["$UUID"], "error_during_execution"),
  ];
  box.script("Begin", failure);
  box.script("The account is signed in again.…", failure);
  await box.start();
  await send(box, id, "Begin");
  const ended = async n => {
    const rows = await box.idles(id, n);
    assert.equal(rows.filter(row => row.type === "idle").at(-1).error?.type, "signin", JSON.stringify(rows.slice(-2)));
    return until(async () => (await queue(box, id)).needs?.why === "ended", "No sign-in wait after a refusal", 20000);
  };
  await ended(1);
  seedClaudeAuth(box.env.HOME);
  await ended(2);
  await box.stop();
  const wait = savedQueue(box.home, id);
  assert.equal(wait.heldBy, "signIn");
  assert.equal(wait.signInStop.interrupted, true);
  // Changing unrelated agent preferences must not look like another login.
  write(path.join(box.env.HOME, ".claude/settings.json"), "{}");
  await box.start();
  await until(async () => (await queue(box, id)).needs?.why === "ended", "The refusal didn't survive restart", 20000);
  assert.equal(box.heard().filter(line => line.type === "user").length, 2);
});

import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { standInCodex } from "./codex.mjs";

test("only the picker asking for sign-ins gets the other computer's names, and a new conversation waits here", { timeout: 120000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  seedPeerSetup(studio.home, relay.url, 1, 2);
  seedPeerSetup(lab.home, relay.url, 2, 2);
  for (const here of [studio, lab]) {
    here.agents.signOut();
    const root = here.agents.root;
    standInCodex(root, { signedIn: here === studio ? "chatgpt" : null });
    Object.assign(here.env, { CODEX_HOME: path.join(root, ".codex"), KUVO_CODEX_ROOT: root });
  }
  const [a, b] = [studio.start(), lab.start()];
  [studio.listener, lab.listener] = await Promise.all([a.ready(), b.ready()]);
  const logs = () => a.log() + "\n" + b.log();
  const route = "models/offered";
  const offered = await read(studio, route);
  assert.ok(offered.models.some(row => row.providerID === provider), JSON.stringify(offered));
  const picker = await until(async () => {
    const list = await read(lab, route + "?signIns=1");
    return list.toSignIn?.some(row => row.needs.account.id === provider) && list;
  }, logs, 30000);
  assert.equal((await read(lab, route)).toSignIn, undefined);
  assert.equal(picker.models.some(row => row.providerID === provider), false);
  assert.equal(picker.startsOn.needs.account.id, provider);
  assert.equal(picker.nobody, undefined);
  const accounts = await until(async () => {
    const answer = await read(lab, "accounts/catalog?layout=rows&used=1");
    return answer.usedElsewhere?.some(row => row.id === provider && row.side === "agents") && answer;
  }, logs, 30000);
  assert.ok(accounts.usedElsewhere.length <= 6);
  assert.equal((await read(lab, "accounts/catalog")).usedElsewhere, undefined);
  const model = picker.startsOn.model;
  assert.equal(model.providerID, provider);
  const made = await read(lab, "sessions", { model, waits:true, folder:lab.home });
  assert.equal(made.needs.account.id, provider);
  const id = made.session;
  for (const words of ["One", "Two"]) assert.equal((await send(lab, id, words)).waits, true);
  assert.equal((await listing(lab, id, 2)).needs.account.id, provider);
  signIn(lab);
  const rows = await until(async () => {
    const rows = (await read(lab, "agents/api/session/" + id + "/message?order=asc")).data;
    return rows.filter(r => r.type === "idle" && r.outcome !== "failed").length === 2 && rows;
  }, logs, 30000);
  assert.deepEqual(rows.filter(r => r.type === "user").map(r => r.text), ["One", "Two"]);
});

test("a bot and a session can wait for their first model through a restart", { timeout: 120000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
  write(path.join(box.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
  await box.start();
  const start = { folder:box.home };
  await read(box, "sessions", start, 409);
  await read(box, "bots", {name:"Old"}, 422);
  const plain = await read(box, "sessions", { ...start, waits:true });
  const named = await read(box, "bots", { name:"With", model:{providerID:provider, id:"gpt-test"}, waits:true, job:"Wait", startJob:true }, 201);
  assert.equal(named.needs.account.id, provider);
  assert.equal(named.firstMessage, null);
  const made = await read(box, "bots", { name:"Without", waits:true, job:"First", startJob:true }, 201);
  assert.equal(made.firstMessage, null);
  assert.equal((await send(box, plain.session, "Waiting")).waits, true);
  assert.equal((await send(box, made.bot.session, "Second")).waits, true);
  assert.equal(box.sent("turn/start").length, 0);
  await box.stop();
  signIn(box);
  await box.start();
  await box.idles(plain.session);
  await box.idles(named.bot.session);
  await box.idles(made.bot.session, 2);
  assert.equal(box.sent("turn/start").length, 4);
});

import { setWakes, wakesOf } from "./wakes.mjs";
import { seedCodexSession } from "./codex.mjs";

test("a bot with a person's waiting message shows the sign-in without a notice", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn:null });
  t.after(() => box.close());
  write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
  write(path.join(box.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
  await box.start();
  const {bot} = await read(box, "bots", { name:"Mira", model:{providerID:provider, id:"gpt-test"}, waits:true }, 201);
  await send(box, bot.session, "WaitHere");
  const held = await listing(box, bot.session, 1);
  assert.match(held.needs.words, /Mira starts on this/);
  const row = await until(async () => {
    const found = (await read(box, "bots")).bots.find(row => row.id === bot.id);
    return found?.now?.state === "needsYou" && found;
  }, "The waiting bot did not ask for a sign-in");
  assert.equal(row.line.waiting, "Needs a sign-in");
  const notices = (await read(box, "notices")).notices.filter(row => row.notice.data?.session === bot.session);
  assert.deepEqual(notices.map(row => row.notice.title), []);
  assert.equal(box.sent("turn/start").length, 0);
});

test("three rounds of one waiting wake-up leave one notice and the newest words", {timeout: 120000}, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const id = "ses_threeRounds";
  box.seed(id);
  const folder = path.join(box.home, "wakes", id);
  write(path.join(folder, "session"), id);
  write(path.join(folder, "directory"), box.home);
  const due = round => (Math.floor(Date.now() / 1000) - 20 + round) + "-Often1-1d";
  write(path.join(folder, "wakes", due(1)), "Round 1");
  await box.start();
  const notices = async () => (await read(box, "notices")).notices
    .filter(row => row.notice.data?.session === id && row.notice.title.includes("needs a sign-in"));
  for (let round = 1; round <= 3; ++round) {
    if (round > 1) setWakes(box.home, id, { wakes:{[due(round)]:"Round " + round} });
    await until(() => wakesOf(box.home, id).wakes[0]?.due > Date.now() / 1000, () => box.log(), 20000);
    const held = await listing(box, id, 1);
    assert.equal(held.items[0].words, "Round " + round);
    assert.match(held.needs.words, /is waiting/);
    await until(async () => (await notices()).length > 0, () => box.log(), 20000);
    assert.equal((await notices()).length, 1);
    await box.stop();
    await box.start();
  }
  signIn(box);
  await box.idles(id);
  assert.equal(box.sent("turn/start").length, 1);
  assert.ok(JSON.stringify(box.sent("turn/start")).includes("Round 3"));
  assert.equal((await notices()).length, 1);
});

for (const older of ["", "source", "destination"]) test(older
  ? "beta 105 as " + older + " keeps the existing move refusal for a missing sign-in"
  : "a move to an unsigned computer carries the model and waits on arrival", {
    timeout: 120000, skip: older && !process.env.KUVO_LEAD_BIN ? "Supply beta 105 as KUVO_LEAD_BIN" : false,
  }, async t => {
  const { computer, relay } = await bench(t, {agents:true});
  const old = older && boxBinary(process.env.KUVO_LEAD_BIN);
  const here = await computer("Studio", older === "source" ? old : undefined);
  const there = await computer("Sandbox", older === "destination" ? old : undefined);
  const {member} = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  for (const box of [here, there]) {
    const root = box.agents.root;
    standInCodex(root, {signedIn:older && box === here ? "chatgpt" : null});
    Object.assign(box.env, {CODEX_HOME:path.join(root, ".codex"), KUVO_CODEX_ROOT:root});
  }
  const id = "ses_movesSignedOut";
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, {recursive:true});
  seedCodexSession(here.home, id, {directory, metadata:{kuvo:{chat:directory}}});
  const [a, b] = [here.start(), there.start()];
  [here.listener, there.listener] = await Promise.all([a.ready(), b.ready()]);
  const logs = () => a.log() + "\n" + b.log();
  const place = await until(async () => {
    const answer = await read(here, "moves/places?kind=chat&id=" + id);
    return answer.places.find(row => row.key === member.key && row.ok && (older || row.needs));
  }, logs, 30000);
  if (older) {
    assert.equal(place.needs, undefined);
  } else {
    assert.equal(place.needs.account.id, provider);
    assert.match(place.confirm.message, /until you sign in\.$/);
    assert.equal((await send(here, id, "BeforeMove")).waits, true);
    await listing(here, id, 1);
  }
  const started = await read(here, "moves", {kind:"chat", id, to:member.key, receipt:true}, 202);
  const done = await until(async () => {
    const result = await read(here, "moves/receipt?id=" + started.move.id);
    return ["done", "failed"].includes(result.state) && result;
  }, logs, 60000);
  if (older) {
    assert.equal(done.state, "failed", JSON.stringify(done));
    assert.match(done.message, /sign.?in|signed in/i);
    assert.equal((await state(here, id)).model.providerID, provider);
    return;
  }
  assert.equal(done.state, "done", JSON.stringify(done));
  assert.equal((await state(there, id)).model.providerID, provider);
  await until(async () => (await queue(there, id)).needs?.account.id === provider, logs, 30000);
  assert.equal((await send(there, id, "AfterMove")).waits, true);
  const held = await listing(there, id, 2);
  assert.deepEqual(held.items.map(row => row.words), ["BeforeMove", "AfterMove"]);
  signIn(there);
  const rows = await until(async () => {
    const rows = await there.agents.rows(there.listener, id);
    return rows.filter(row => row.type === "idle" && row.outcome !== "failed").length === 2 && rows;
  }, logs, 30000);
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["BeforeMove", "AfterMove"]);
});
