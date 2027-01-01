// Real residents, conversation storage and queues. Only the coding agent, its sign-ins
// and the relay are scripted. No provider or account is contacted.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { provider, scriptedCodex, seedCodexAuth } from "./codex.mjs";
import { savedLine, savedQueue, saveQueue } from "./line.mjs";
import { feedOf } from "./agent-feed.mjs";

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

const beta105 = namedBeta("KUVO_CONFORMANCE_BETA105_BOX_BIN", { debug: true });
test("beta 105 reads a held queue, keeps the messages, and a later box can take it back", {
  timeout: 90000, skip: beta105.skip,
}, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const old = await beta105.load();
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
  const edit = "sessions/" + id + "/queue/msg_Saved/edit";
  const opened = await read(box, edit);
  await read(box, edit, {revision:opened.revision, words:"Edited"});
  await box.stop();
  assert.equal(savedQueue(box.home, id).signInStop.account.id, provider);
  signIn(box);
  await box.start();
  const rows = await box.idles(id);
  assert.deepEqual(rows.filter(r => r.type === "user").map(r => r.text), ["Edited"]);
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
import { seedClaudeAuth, standInClaude, textOf } from "./stand-ins/claude-stand-in.mjs";

// The adapters read local sign-in metadata. A partial file isn't evidence of a sign-out.
for (const [agent, start, files] of [
  [provider, signedIn => scriptedCodex({ signedIn: signedIn ? "chatgpt" : null }),
    env => [path.join(env.CODEX_HOME, "auth.json")]],
  ["claude-code", signedIn => scriptedClaude({ signedIn }),
    env => ["", ".claude"].map(dir => path.join(env.HOME, dir, ".claude.json"))],
]) for (const status of ["signed in", "signed out", "unreadable"]) {
  test(`${agent} checks local sign-in before sending (${status})`, { timeout: 60000 }, async t => {
    const box = await start(status !== "signed out");
    t.after(() => box.close());
    const id = "ses_probe";
    box.seed(id);
    if (status === "unreadable") for (const file of files(box.env)) write(file, "{");
    await box.start();
    await send(box, id, "Hello");
    const line = await queue(box, id);
    if (status === "signed out") {
      assert.equal(line.needs?.account.id, agent, JSON.stringify(line));
      assert.deepEqual(line.waiting.map(item => item.text), ["Hello"]);
      assert.deepEqual(await box.rows(id), []);
    } else {
      assert.equal(line.paused, false, JSON.stringify(line));
      const rows = await box.idles(id);
      assert.equal(rows.at(-1).outcome, "succeeded", JSON.stringify(rows));
      assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["Hello"]);
    }
  });
}

const refusal = [
  { type:"assistant", error:"authentication_failed", message:{ id:"auth", role:"assistant", content:[{type:"text", text:"Sign in again."}] } },
  result(["$UUID"], "error_during_execution"),
];

function changeClaudeLogin(box) {
  for (const folder of ["", ".claude"]) {
    const file = path.join(box.env.HOME, folder, ".claude.json");
    const record = readJSON(file);
    record.oauthAccount.accountUuid = "another";
    write(file, JSON.stringify(record));
  }
}

test("a rejected sign-in keeps the following message until another account is confirmed", { timeout:60000 }, async t => {
  const box = await scriptedClaude({signedIn:false});
  t.after(() => box.close());
  const id = "ses_rejectedOrder";
  box.seed(id);
  box.script("First", refusal);
  await box.start();
  for (const text of ["First", "Next"]) await send(box, id, text);
  await listing(box, id, 2);
  seedClaudeAuth(box.env.HOME);
  const first = await box.idles(id);
  assert.equal(first.find(row => row.type === "idle").error?.type, "signin");
  const prompts = () => box.heard().filter(line => line.type === "user").map(textOf);
  const held = async () => {
    await until(async () => prompts().length > 1 || (await queue(box, id)).needs?.why === "ended", () => box.log(), 20000);
    assert.deepEqual(prompts(), ["First"]);
  };
  await held();
  assert.deepEqual((await listing(box, id, 1)).items.map(row => row.words), ["Next"]);
  await box.stop();
  await box.start();
  await held();
  changeClaudeLogin(box);
  const rows = await box.idles(id, 2);
  assert.deepEqual(prompts(), ["First", "Next"]);
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["First", "Next"]);
});

for (const queued of [true, false]) test(queued
  ? "two token refreshes cannot spend both Next and Last on a refused login"
  : "two token refreshes give a refused turn one continuation across restart",
{timeout:90000}, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_refresh";
  box.seed(id);
  box.script("Begin", refusal);
  box.script("Next", refusal);
  box.script("The account is signed in again.…", refusal);
  const users = () => box.heard().filter(row => row.type === "user").length;
  const rejected = async count => {
    const rows = await box.idles(id,count);
    assert.equal(rows.filter(row => row.type === "idle").at(-1).error?.type, "signin");
    await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(),20000);
  };
  const refresh = token => {
    const file = path.join(box.env.HOME,".claude",".credentials.json");
    const auth = readJSON(file);
    auth.claudeAiOauth.accessToken = token;
    write(file,JSON.stringify(auth));
  };
  await box.start();
  await send(box,id,"Begin");
  await rejected(1);
  if (queued) {
    for (const words of ["Next","Last"]) await send(box,id,words);
    await listing(box,id,2);
  }
  refresh("first-renewal");
  await rejected(2);
  if (queued) assert.deepEqual((await listing(box,id,1)).items.map(row => row.words), ["Last"]);
  if (!queued) {
    await box.stop();
    await box.start();
    await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(),20000);
  }
  const feed = await feedOf(box.listener,undefined);
  try {
    refresh("second-renewal");
    await feed.next(event => event.type === "kuvo.agent.account.changed" &&
      event.data.integrationID === "claude-code", "second renewal");
  } finally { feed.close(); }
  const held = await until(async () => {
    const q = await queue(box,id);
    return (users() > 2 || q.bar?.idle?.go?.id === "resume") && q;
  }, () => JSON.stringify({users:users(),saved:savedQueue(box.home,id)})+"\n"+box.log(),20000);
  assert.equal(users(),2);
  assert.equal(held.needs.account.id,"claude-code");
  if (queued) {
    assert.deepEqual(held.items.map(row => row.words),["Last"]);
    await read(box,"sessions/"+id+"/queue/resume",{});
  } else {
    changeClaudeLogin(box);
  }
  const rows = await box.idles(id,3);
  assert.equal(users(),3);
  if (queued) assert.deepEqual(rows.filter(r => r.type === "user").map(r => r.text),["Begin","Next","Last"]);
});

test("a rejected sign-in stops a turn again after one continuation", { timeout: 90000 }, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_endedTwice";
  box.seed(id);
  box.script("Begin", refusal);
  box.script("The account is signed in again.…", refusal);
  await box.start();
  await send(box, id, "Begin");
  const ended = async n => {
    const rows = await box.idles(id, n);
    assert.equal(rows.filter(row => row.type === "idle").at(-1).error?.type, "signin", JSON.stringify(rows.slice(-2)));
    return until(async () => (await queue(box, id)).needs?.why === "ended", "No sign-in wait after a refusal", 20000);
  };
  await ended(1);
  await box.stop();
  seedClaudeAuth(box.env.HOME);
  await box.start();
  await until(async () => (await queue(box, id)).needs?.why === "ended", "Rewriting the same login released it");
  assert.equal(box.heard().filter(line => line.type === "user").length, 1);
  changeClaudeLogin(box);
  await ended(2);
  await box.stop();
  const wait = savedQueue(box.home, id);
  assert.equal(wait.heldBy, "signIn");
  assert.ok(wait.interruptedAt > 0);
  // Changing unrelated agent preferences must not look like another login.
  write(path.join(box.env.HOME, ".claude/settings.json"), "{}");
  await box.start();
  await until(async () => (await queue(box, id)).needs?.why === "ended", "The refusal didn't survive restart", 20000);
  assert.equal(box.heard().filter(line => line.type === "user").length, 2);
});

import { bench, namedBeta } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { standInCodex } from "./codex.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";
import { accountStore, runOpenCode } from "./stand-ins/opencode-sign-ins.mjs";

const signInOffer = page => page.groups.find(group => group.id === "agents")?.rows.find(row => row.id === "no-agent");

async function followOverview(t, box) {
  const stream = await openLine(box.listener, "?lines=1", "kuvo/settings/tabs/overview/events", headers, 30000);
  t.after(() => stream.close());
  assert.equal(stream.status, 200);
  const frames = stream.frames();
  return async shown => {
    for (;;) {
      const tab = (await frames.next()).value;
      const page = tab.sections[0];
      if (page && tab.retryAfter === 10000 && (shown === undefined || !!signInOffer(page) === shown)) return page;
    }
  };
}

test("an unreadable sign-in keeps the offer off Overview until the file is readable", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const file = path.join(box.env.CODEX_HOME, "auth.json");
  const session = "ses_overview";
  box.seed(session, { permissions: [{ action: "*", resource: "*", effect: "allow" }] });
  write(file, "{");
  await box.start();
  const overview = await followOverview(t, box);
  assert.equal(signInOffer(await overview()), undefined);
  write(file, "{}");
  assert.equal(signInOffer(await overview(true)).section, "accounts");
  const agent = await read(box, "agent-tools", { name: "settings_read", arguments: { page: "computer" }, session });
  assert.equal(agent.isError, false, agent.text);
  assert.match(agent.text, /\n- no-agent:/);
  assert.equal(box.heard().length, 0);
});

test("a new sandbox offers sign-in on its first Overview before anyone opens Accounts", {
  timeout: 60000, skip: process.platform === "win32" && "The sandbox image uses a Unix OpenCode executable",
}, async t => {
  const { guestEnv } = await rentedSandbox(t);
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio"), box = await computer("Lab");
  seedPeerSetup(studio.home, relay.url);
  const { member, save } = seedPeerSetup(box.home, relay.url, 2);
  save("run/rental-broker.json", {
    rental: guestEnv.KUVO_RENTAL_ID, computer: member.key, enrolled: true,
    setup: readJSON(path.join(box.home, "run/link.json")).setup.id,
    broker: Buffer.alloc(32, 7).toString("base64url"), nonce: 0, revision: 0, demand_revision: 0,
  });
  studio.agents.signOut();
  box.agents.signOut();
  const root = box.agents.root;
  Object.assign(box.env, guestEnv, { CODEX_HOME: path.join(root, ".codex"), KUVO_CODEX_ROOT: root,
    CLAUDE_CONFIG_DIR: path.join(root, ".claude") });
  standInClaude({ root, signedIn: false });
  standInCodex(root, { signedIn: null });
  write(path.join(box.home, "tools/opencode/opencode"), `#!/bin/sh\n${runOpenCode}\n`, { mode: 0o755 });
  [studio.listener, box.listener] = await Promise.all([studio.start().ready(), box.start().ready()]);
  const overview = await followOverview(t, box);
  assert.equal(signInOffer(await overview(true)).section, "accounts");
  // Both residents have checked every sign-in, including the unopened provider store.
  await until(async () => (await read(studio, "models/offered?signIns=1")).nobody, "Sign-ins never settled");
  const passive = await read(box, "accounts/catalog?layout=rows&passive=1");
  const states = Object.fromEntries(passive.agents.map(row => [row.id, row.state]));
  assert.equal(passive.engineDown?.reason, "notRunning");
  assert.equal(states.antigravity, "unchecked");
  assert.equal(signInOffer(await read(box, "settings/computer"))?.section, "accounts", JSON.stringify(states));

  // A plan just added on Studio reaches this computer without opening Accounts on either.
  studio.agents.signIn();
  await until(async () => (await read(box, "accounts/catalog?agents=1&used=1&versions=known"))
    .usedElsewhere?.some(plan => plan.id === "antigravity"), "The other computer’s plan never arrived", 30000);
  const plans = await read(box, "accounts/catalog?ahead=1&used=1");
  assert.deepEqual(plans.usedElsewhere, [{ id: "antigravity", side: "agents" }]);
  for (const id of ["claude-code", "codex-cli", "antigravity", "cursor", "opencode-agent"]) {
    const row = plans.agents.find(row => row.id === id);
    assert.equal(row?.state, "signedOut", id);
    if (id === "antigravity") assert.ok(row.actions.some(action => action.id === "signIn"));
  }
  assert.equal(plans.engineDown, undefined);
  assert.equal(fs.existsSync(accountStore(root)), false);
  assert.equal(fs.existsSync(path.join(box.home, "data/opencode/opencode.db")), false);
  signIn(box);
  await overview(false);
  assert.equal(signInOffer(await read(box, "settings/computer")), undefined);
});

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
  assert.ok(picker.signInsRevision);
  const same = await read(lab, route + "?signIns=1&signInsRevision=" + picker.signInsRevision);
  assert.equal(same.toSignIn, undefined);
  assert.equal(same.signInsUnchanged, true);
  assert.equal(same.signInsRevision, picker.signInsRevision);
  const changed = await read(lab, route + "?signIns=1&signInsRevision=older");
  assert.deepEqual(changed.toSignIn, picker.toSignIn);
  assert.equal(changed.signInsUnchanged, undefined);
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
  // The agent here has never listed its models: the conversation says the name another computer has.
  const said = (await read(lab, "sessions/models?sessions=" + id)).sessions[id];
  const names = picker.toSignIn.find(row => row.needs.account.id === provider).models;
  assert.equal(said.needs.account.id, provider);
  assert.equal(said.name, names.find(row => row.id === model.id).name);
  assert.notEqual(said.name, model.id);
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
  const ben = (await read(box, "bots", { name:"Ben", waits:true }, 201)).bot;
  assert.equal(made.firstMessage, null);
  assert.equal((await send(box, plain.session, "Waiting")).waits, true);
  assert.equal((await send(box, made.bot.session, "Second")).waits, true);
  assert.equal(box.sent("turn/start").length, 0);
  await box.stop();
  if (process.env.KUVO_LEAD_BIN) {
    await box.start(boxBinary(process.env.KUVO_LEAD_BIN));
    for (const id of [plain.session, made.bot.session]) assert.equal((await queue(box, id)).paused, true);
    await box.stop();
  }
  // A saved bot with no model and no request to take the first available one.
  const file = path.join(box.home, "agents/sessions", ben.session, "session.json");
  const header = readJSON(file);
  assert.equal(header.metadata.kuvo.waitsForModel, true);
  delete header.metadata.kuvo.waitsForModel;
  write(file, JSON.stringify(header));
  signIn(box);
  await box.start();
  await box.idles(plain.session);
  await box.idles(named.bot.session);
  await box.idles(made.bot.session, 2);
  assert.equal(readJSON(file).model ?? null, null);
  assert.equal(readJSON(path.join(box.home, "bots", ben.id, "bot.json")).model ?? null, null);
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
  await until(async () => (await notices()).length === 0, "The resolved sign-in still has a notice");
});

// 105 must refuse rather than substitute an account. From 106 on, the
// destination can keep the waiting messages until its own sign-in succeeds.
const beta106 = namedBeta("KUVO_CONFORMANCE_BETA106_BOX_BIN", { debug: true });
for (const scenario of ["current", "source", "destination", "work", "first", "side", "substitute", "from106", "to106"]) {
  const modern = scenario === "from106" || scenario === "to106";
  const first = scenario === "first";
  const work = scenario === "work";
  const side = scenario === "side";
  const substitute = scenario === "substitute";
  const legacy = scenario === "source" || scenario === "destination" || side || substitute;
  const title = {
    from106: "waiting messages from beta 106 arrive in order after sign-in",
    to106: "waiting messages sent to beta 106 arrive in order after sign-in",
    current: "a move to an unsigned computer carries the model and waits on arrival",
    work: "a missing account slot never falls back to the signed-in personal account",
    substitute: "beta 105 cannot substitute a different login for the main conversation",
    side: "beta 105 cannot substitute a different login for a side chat",
    first: "a moved conversation with no model takes its first sign-in on arrival",
  };
  test(title[scenario] ?? "beta 105 as " + scenario + " keeps the existing move refusal for a missing sign-in", {
    timeout: 120000, skip: legacy ? beta105.skip : modern && beta106.skip,
  }, async t => {
    const { computer, relay } = await bench(t, {agents:true});
    const source = scenario === "source" || scenario === "from106";
    const peer = legacy ? await beta105.load() : modern ? await beta106.load() : undefined;
    const here = await computer("Studio", source ? peer : undefined);
    const there = await computer("Sandbox", source ? undefined : peer);
    const {member} = seedPeerSetup(here.home, relay.url);
    seedPeerSetup(there.home, relay.url, 2);
    for (const box of [here, there]) {
      if (first) box.agents.signOut();
      const root = box.agents.root;
      standInCodex(root, {signedIn:(work ? box === there : side || substitute || legacy && box === here) ? "chatgpt" : null});
      Object.assign(box.env, {CODEX_HOME:path.join(root, ".codex"), KUVO_CODEX_ROOT:root});
    }
    const id = "ses_movesSignedOut";
    const directory = path.join(here.home, "chats");
    fs.mkdirSync(directory, {recursive:true});
    seedCodexSession(here.home, id, {directory, metadata:{kuvo:{chat:directory}}});
    if (first) {
      const file = path.join(here.home,"agents/sessions",id,"session.json");
      const row = readJSON(file);
      delete row.model;
      row.metadata.kuvo.waitsForModel = true;
      write(file,JSON.stringify(row));
    }
    if (work || side || substitute) {
      const named = side ? "ses_side" : id;
      if (side) seedCodexSession(here.home, named, {directory, metadata:{kuvo:{sideOf:id}}});
      const file = path.join(here.home,"agents/sessions",named,"session.json");
      const row = readJSON(file);
      row.model.providerID = provider + "@account2";
      write(file,JSON.stringify(row));
      write(path.join(here.home,"agents/accounts.json"),JSON.stringify([{formatVersion:1},{kind:"codex",id:"account2",label:"Work"}]));
      write(path.join(here.home,"agents/codex/accounts/account2/fixture"),"empty");
    }
    const [a, b] = [here.start(), there.start()];
    [here.listener, there.listener] = await Promise.all([a.ready(), b.ready()]);
    const logs = () => a.log() + "\n" + b.log();
    const place = await until(async () => {
      const answer = await read(here, "moves/places?kind=chat&id=" + id);
      return answer.places.find(row => row.key === member.key && row.ok && (legacy || first || row.needs));
    }, logs, 30000);
    if (legacy) {
      assert.equal(place.needs, undefined);
    } else {
      if (!first) {
        assert.equal(place.needs?.account.id, work ? provider + "@account2" : provider);
        assert.match(place.confirm.message, /until you sign in\.$/);
      }
      assert.equal((await send(here, id, "BeforeMove")).waits, true);
      await listing(here, id, 1);
    }
    const started = await read(here, "moves", {kind:"chat", id, to:member.key, receipt:true}, 202);
    const done = await until(async () => {
      const result = await read(here, "moves/receipt?id=" + started.move.id);
      return ["done", "failed"].includes(result.state) && result;
    }, logs, 60000);
    if (legacy) {
      assert.equal(done.state, "failed", JSON.stringify(done));
      assert.match(done.message, /sign.?in|signed in/i);
      if (side) assert.equal((await state(here,"ses_side")).model.providerID,provider + "@account2");
      assert.equal((await state(here, id)).model.providerID, substitute ? provider + "@account2" : provider);
      return;
    }
    assert.equal(done.state, "done", JSON.stringify(done));
    if (work) {
      assert.equal((await state(there,id)).model.providerID,provider + "@account2");
      await until(async () => (await queue(there,id)).needs?.account.id === provider + "@account2",logs,20000);
      assert.equal((await listing(there,id,1)).items[0].words,"BeforeMove");
    } else if (first) {
      assert.equal((await listing(there,id,1)).paused, true);
    } else {
      assert.equal((await state(there, id)).model.providerID, provider);
      await until(async () => (await queue(there, id)).needs?.account.id === provider, logs, 30000);
    }
    assert.equal((await send(there, id, "AfterMove")).waits, true);
    const held = await listing(there, id, 2);
    assert.deepEqual(held.items.map(row => row.words), ["BeforeMove", "AfterMove"]);
    if (work) {
      await read(there,"sign-in/action?integration=codex-cli%40account2&agents=1",{action:"addKey",key:"sk-fixture"});
    } else {
      signIn(there);
    }
    const rows = await until(async () => {
      const rows = await there.agents.rows(there.listener, id);
      return rows.filter(row => row.type === "idle" && row.outcome !== "failed").length === 2 && rows;
    }, logs, 30000);
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["BeforeMove", "AfterMove"]);
    assert.equal((await state(there,id)).model.providerID, work ? provider + "@account2" : provider);
  });
}

test("a limit on the first released message holds the second before the next handoff", {timeout:60000}, async t => {
  const box = await scriptedCodex({signedIn:null});
  t.after(() => box.close());
  const id = "ses_limitOrder";
  box.seed(id);
  const error = {message:"You've hit your usage limit. Try again in 600 seconds.", codexErrorInfo:"usageLimitExceeded"};
  box.script("First", [["error", {error,willRetry:false}], {end:{status:"failed",error}}]);
  await box.start();
  for (const words of ["First", "Next"]) await send(box, id, words);
  signIn(box);
  await box.idles(id);
  await until(async () => box.sent("turn/start").length > 1 || (await queue(box,id)).limit, () => box.log(), 20000);
  assert.equal(box.sent("turn/start").length, 1);
  assert.deepEqual((await listing(box,id,1)).items.map(row => row.words), ["Next"]);
  // Crash boundary. The end is durable and the agent is idle, but its event
  // has not yet recorded the limit in the queue.
  await box.stop();
  const {waiting} = savedQueue(box.home,id);
  // Next can already be in the agent's inbox. It must be saved exactly once.
  assert.deepEqual([...waiting, ...savedLine(box.home,id)].map(row => row.text), ["Next"]);
  saveQueue(box.home,id,{waiting,paused:false,held:[],afterSignIn:true});
  await box.start();
  // The limit can be known before the first combined queue and inbox listing.
  const held = await until(async () => {
    const line = await queue(box,id);
    return (box.sent("turn/start").length > 1 || (line.limit && line.items != null)) && line;
  }, () => box.log(), 20000);
  assert.equal(box.sent("turn/start").length,1);
  assert.deepEqual(held.items.map(row => row.words), ["Next"]);
});

test("an open edit keeps its place through a sign-in", {timeout:60000}, async t => {
  const box = await scriptedCodex({signedIn:null});
  t.after(() => box.close());
  const id = "ses_editOrder";
  box.seed(id);
  await box.start();
  for (const words of ["First", "Next"]) await send(box,id,words);
  const edit = "sessions/" + id + "/queue/msg_First/edit";
  const opened = await read(box,edit);
  signIn(box);
  await until(async () => !(await queue(box,id)).paused, "Still paused", 20000);
  await read(box, edit, {revision:opened.revision,words:"Edited"});
  const rows = await box.idles(id,2);
  assert.deepEqual(rows.filter(r => r.type === "user").map(r => r.text), ["Edited","Next"]);
});

test("removing the last waiting message leaves no wait on restart", {timeout:60000}, async t => {
  const box = await scriptedCodex({signedIn:null});
  t.after(() => box.close());
  const id = "ses_signEmpty";
  box.seed(id);
  box.seed("ses_control");
  await box.start();
  await send(box,id,"Only");
  await send(box,"ses_control","Control");
  const removed = await request(box.listener, "DELETE", "kuvo/sessions/" + id + "/queue/msg_Only?receipt=msg_removed", undefined, headers);
  assert.equal(removed.status,200,removed.text);
  await box.stop();
  await box.start();
  await until(async () => (await queue(box,"ses_control")).needs, "No account reading");
  assert.equal((await queue(box,id)).paused,false);
  assert.equal((await queue(box,id)).needs,undefined);
});

test("a plan chosen before model discovery survives restart", {timeout:60000}, async t => {
  const box = await scriptedCodex({signedIn:null});
  t.after(() => box.close());
  const id = "ses_savedPlan";
  box.seed(id);
  const file = path.join(box.home,"agents/sessions",id,"session.json");
  const row = readJSON(file);
  row.model.providerID = "claude-code";
  write(file,JSON.stringify(row));
  box.go("codex-refuses-models");
  await box.start();
  await send(box,id,"Chosen");
  await read(box,"sign-in/action?integration=codex-cli&agents=1",{action:"addKey",for:id,key:"sk-fixture"});
  await box.stop();
  assert.equal(box.sent("turn/start").length,0);
  fs.unlinkSync(path.join(box.root,"codex-refuses-models"));
  await box.start();
  await box.idles(id);
  assert.equal((await state(box,id)).model.providerID,provider);
  assert.equal(box.sent("turn/start").length,1);
});

test("an open second edit holds the third message across an automatic reset", { timeout:60000 }, async t => {
  const box = await scriptedCodex({signedIn:null});
  t.after(() => box.close());
  const id = "ses_resetOrder";
  box.seed(id);
  const error = {message:"You've hit your usage limit. Try again in 6 seconds.", codexErrorInfo:"usageLimitExceeded"};
  box.script("First", [["error", {error,willRetry:false}], {end:{status:"failed",error}}]);
  await box.start();
  for (const words of ["First", "Second", "Third"]) await send(box, id, words);
  signIn(box);
  await until(async () => (await queue(box,id)).limit?.resetsAt, () => box.log(), 20000);
  const edit = "sessions/" + id + "/queue/msg_Second/edit";
  const opened = await read(box,edit);
  await until(async () => !(await queue(box,id)).paused, "The limit did not reset", 20000);
  await read(box, edit, {revision:opened.revision,words:"Edited"});
  const rows = await box.idles(id,3);
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), ["First","Edited","Third"]);
});

async function terminalLogout(box) {
  const feed = await feedOf(box.listener, undefined);
  try {
    fs.unlinkSync(path.join(box.env.HOME,".claude",".credentials.json"));
    await feed.next(event => event.type === "kuvo.agent.account.changed"
      && event.data.integrationID === "claude-code", "the confirmed logout");
  } finally {
    feed.close();
  }
  await until(async () => {
    const list = await read(box, "accounts/catalog?layout=rows");
    return list.agents.some(row => row.id === "claude-code" && row.state === "signedOut");
  }, "The terminal logout wasn't observed", 15000);
}

test("a confirmed terminal sign-out and return renews the same refused account", {timeout:60000}, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_signedBackIn";
  box.seed(id);
  box.script("Start",refusal);
  await box.start();
  await send(box,id,"Start");
  await box.idles(id);
  await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(), 20000);
  await terminalLogout(box);
  seedClaudeAuth(box.env.HOME);
  await box.idles(id,2);
  assert.equal(box.heard().filter(row => row.type === "user").length, 2);
});

const choice = "?integration=codex-cli&agents=1";

for (const mode of ["cancel", "change", "restart", "unseen", "rollback"]) test({
  cancel: "cancelling a different plan lets the renewed account send Next",
  change: "a completed change of plan continues the interrupted turn once",
  restart: "the same refused account can return while the computer is off",
  unseen: "an unseen logout and replacement login give the same account one more try",
  rollback: "a turn begun on beta 105 takes over an interrupted turn on upgrade",
}[mode], {timeout:90000, skip:mode === "rollback" && beta105.skip}, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_changePlan";
  if (mode === "cancel" || mode === "change") {
    const root = box.env.HOME;
    const bin = standInCodex(root, {signedIn:null});
    Object.assign(box.env, {CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root, PATH:bin + path.delimiter + box.env.PATH});
  }
  box.seed(id);
  box.script("Begin",refusal);
  await box.start();
  await send(box,id,"Begin");
  await box.idles(id);
  await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(),20000);
  const users = rows => rows.filter(row => row.type === "user").map(row => row.text);
  if (mode === "change") {
    await read(box,"sign-in/action"+choice,{action:"addKey",key:"sk-fixture",for:id});
    const rows = await box.idles(id,2);
    assert.equal((await state(box,id)).model.providerID,provider);
    assert.deepEqual(users(rows), ["Begin","The account is signed in again. Go on with what you were doing."]);
    return;
  }
  await send(box,id,"Next");
  await listing(box,id,1);
  if (mode === "rollback") {
    await box.stop();
    changeClaudeLogin(box);
    await box.start(await beta105.load());
    await read(box,"sessions/"+id+"/queue/resume",{});
    assert.deepEqual(users(await box.idles(id,2)), ["Begin","Next"]);
    await box.stop();
    await box.start();
    await send(box,id,"Control");
    const rows = await until(async () => {
      const rows = await box.rows(id);
      return users(rows).includes("Control") && rows.at(-1)?.type === "idle" && rows;
    }, () => box.log(),20000);
    assert.deepEqual(users(rows), ["Begin","Next","Control"]);
    return;
  }
  const page = mode === "cancel" && await read(box,"sign-in/start"+choice,{methodID:"chatgpt",for:id});
  if (mode === "unseen") {
    await box.stop();
    fs.unlinkSync(path.join(box.env.HOME,".claude",".credentials.json"));
    box.script("Next",refusal);
  } else {
    await terminalLogout(box);
    if (!page) await box.stop();
  }
  seedClaudeAuth(box.env.HOME);
  if (page) {
    await until(async () => (await read(box,"accounts/catalog?layout=rows")).agents
      .some(row => row.id === "claude-code" && row.state === "signedIn"), "Claude did not return",15000);
    assert.equal(users(await box.rows(id)).length,1);
    await read(box,"sign-in/action"+choice,{action:"cancel",attempt:page.attemptID});
  } else await box.start();
  assert.deepEqual(users(await box.idles(id,2)), ["Begin","Next"]);
  if (mode === "unseen") {
    await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(),20000);
    await box.stop();
    await box.start();
    await until(async () => (await queue(box,id)).needs?.why === "ended", () => box.log(),20000);
    assert.deepEqual(users(await box.rows(id)), ["Begin","Next"]);
  }
});

test("Chief inherits the order of a beta 105 queue with an open edit", {
  timeout:90000, skip:beta105.skip,
}, async t => {
  const {computer} = await bench(t,{agents:true});
  const box = await computer("Studio");
  box.agents.signOut();
  write(path.join(box.home,"bin/bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  fs.unlinkSync(path.join(box.home,"run/link.json"));
  const old = box.start(await beta105.load());
  box.listener = await old.ready();
  const id = await until(async () => {
    const list = await read(box,"bots");
    return list.bots.find(row => row.id === list.primaryBot)?.session;
  }, () => old.log(),30000);
  for (const text of ["First","Second"]) await send(box,id,text);
  await listing(box,id,2);
  await old.stop();
  const running = box.start();
  box.listener = await running.ready();
  const edit = "sessions/"+id+"/queue/msg_First/edit";
  const opened = await read(box,edit);
  box.agents.signIn();
  await read(box,"agents/api/integration?fresh=1");
  await until(async () => (await state(box,id))?.model?.providerID === "antigravity", () => running.log(),30000);
  // Observe the handoff decision while the editor is still open.
  await until(() => {
    const saved = savedQueue(box.home,id);
    return box.agents.inputs().length || saved?.afterSignIn && !saved.paused;
  }, () => running.log(),20000);
  await read(box,edit,{revision:opened.revision,words:"Edited"});
  await until(() => box.agents.inputs().length >= 2, () => running.log(),30000);
  assert.deepEqual(box.agents.inputs().map(text => text.split("\n").at(-1)),["Edited","Second"]);
});

for (const chief of [false, true]) test(chief
  ? "Chief keeps a reserved plan when another account signs in first"
  : "Stop and Resume keep the chosen plan while discovery is late", {timeout:90000}, async t => {
  const {computer} = await bench(t,{agents:true});
  const box = await computer("Plan");
  box.agents.signOut();
  const root = box.agents.root;
  standInCodex(root, {signedIn:null});
  Object.assign(box.env, {CODEX_HOME:path.join(root, ".codex"), KUVO_CODEX_ROOT:root});
  let id = "ses_lateChoice";
  if (chief) {
    write(path.join(box.home,"bin/bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    fs.unlinkSync(path.join(box.home,"run/link.json"));
  } else {
    box.agents.seed(id);
    box.agents.go("codex-refuses-models");
  }
  const running = box.start();
  box.listener = await running.ready();
  if (chief) id = await until(async () => {
    const list = await read(box,"bots");
    return list.bots.find(row => row.id === list.primaryBot)?.session;
  }, () => running.log(),30000);
  await send(box,id,"Reserved");
  const query = "?integration=codex-cli&agents=1";
  if (chief) {
    await read(box, "sign-in/start"+query, {methodID:"chatgpt",for:id});
  } else {
    await read(box,"sign-in/action"+query,{action:"addKey",for:id,key:"sk-fixture"});
    await read(box,"sessions/"+id+"/stop",{});
  }
  box.agents.signIn();
  await read(box,"agents/api/integration?fresh=1");
  await until(async () => (await read(box,"models/offered")).models.some(m => m.providerID === "antigravity"), () => running.log(),20000);
  if (chief) {
    box.agents.go("codex-login-complete");
  } else {
    const resumed = await read(box,"sessions/"+id+"/queue/resume",{});
    assert.equal(resumed.paused,true,JSON.stringify(resumed));
    await running.stop();
    fs.unlinkSync(path.join(root,"codex-refuses-models"));
    box.listener = await box.start().ready();
  }
  await until(async () => (await box.agents.rows(box.listener,id)).some(r => r.type === "idle"), () => running.log(), 30000);
  assert.deepEqual(box.agents.inputs(), []);
  assert.equal((await state(box,id)).model.providerID,provider);
});

// Only the side chat of the second chosen session is waiting. Neither the
// root's queue nor a check of its immediate side chats would catch it.
for (const accepts of [false, true]) test(accepts
  ? "a project takes a side chat's waiting messages in order on its chosen account"
  : "a project refuses the whole family before pausing when the peer cannot keep sign-in waits",
  {timeout:100000}, async t => {
  const {computer, relay} = await bench(t,{agents:true});
  const source = await computer("Studio"), dest = await computer("Lab");
  const {member} = seedPeerSetup(source.home,relay.url);
  seedPeerSetup(dest.home,relay.url,2);
  const work = box => path.join(box.home,"agents/codex/accounts/account2");
  for (const box of [source,dest]) {
    const root = box.agents.root;
    standInCodex(root,{signedIn:"chatgpt"});
    Object.assign(box.env,{CODEX_HOME:path.join(root,".codex"),KUVO_CODEX_ROOT:root});
    write(path.join(box.home,"agents/accounts.json"),JSON.stringify([{formatVersion:1},{kind:"codex",id:"account2",label:"Work"}]));
    write(path.join(work(box),"fixture"),"empty");
  }
  if (!accepts) dest.env.KUVO_TEST_NO_SIGN_IN_WAITS = "1";
  const id = "ses_projectWait", other = "ses_selected", side = "ses_workSide";
  const directory = path.join(source.env.HOME,"project");
  write(path.join(directory,"page"),"saved");
  for (const root of [id,other]) source.agents.seed(root,{directory});
  seedCodexSession(source.home,side,{directory,metadata:{kuvo:{sideOf:other}}});
  const file = path.join(source.home,"agents/sessions",side,"session.json");
  const header = readJSON(file);
  header.model.providerID = provider+"@account2";
  write(file,JSON.stringify(header));
  const a = source.start(), b = dest.start();
  [source.listener,dest.listener] = await Promise.all([a.ready(),b.ready()]);
  const logs = () => a.log()+"\n"+b.log();
  await until(async () => (await read(source,"moves/places?kind=chat&id="+id)).places.some(p => p.key===member.key && p.ok),logs,30000);
  const words = ["First","Second"];
  for (const word of words) assert.equal((await send(source,side,word)).waits,true);
  assert.deepEqual((await listing(source,side,2)).items.map(m=>m.words),words);
  if (!accepts) await source.agents.holdTurn(id);
  const start = await request(source.listener,"POST","kuvo/moves",{kind:"chat",id,project:true,with:[other],to:member.key,receipt:true},headers);
  if (!accepts) {
    assert.equal(start.status,409,start.text);
    assert.match(start.json.message,/update.*waiting messages/i);
    assert.equal(start.json.reason,"session");
    assert.equal(start.json.field,other);
    assert.equal(source.agents.cancels(id),0);
    assert.deepEqual((await listing(source,side,2)).items.map(m=>m.words),words);
    await source.agents.finishTurn(id);
    return;
  }
  assert.equal(start.status,202,start.text);
  await until(async () => {
    const result = await read(source,"moves/receipt?id="+start.json.move.id);
    assert.notEqual(result.state,"failed",JSON.stringify(result));
    return result.state==="done";
  },logs,50000);
  const q = await listing(dest,side,2);
  assert.equal(q.needs?.account.id,provider+"@account2");
  assert.deepEqual(q.items.map(m=>m.words),words);
  assert.equal((await state(dest,side)).model.providerID,provider+"@account2");
  await read(dest,"sign-in/action?integration=codex-cli%40account2&agents=1",{action:"addKey",key:"sk-fixture"});
  await until(async () => (await dest.agents.rows(dest.listener,side)).filter(row=>row.type==="idle").length===2,logs,30000);
  const calls = fs.readFileSync(path.join(dest.agents.root,"codex-heard.jsonl"),"utf8").trim().split("\n").map(line=>JSON.parse(line));
  const turns = calls.filter(row=>row.message?.method==="turn/start");
  assert.equal(turns.length,2);
  for (const [i,turn] of turns.entries()) {
    assert.ok(JSON.stringify(turn.message.params.input).includes(words[i]));
    assert.equal(calls.find(row=>row.pid===turn.pid && row.env)?.env.CODEX_HOME,work(dest));
  }
});

for (const mode of ["old", "new", "choosing", "restart", "own", "first"]) test({
  old: "a transfer of waiting work cannot reach 105 even with both accounts ready",
  new: "a login changed during transfer never redirects waiting work",
  own: "moving during the chosen account’s sign-in leaves it local and waits at the destination",
  restart: "an unfinished sign-in cannot redirect a move after a crash",
  choosing: "a conversation stays here while the other plan's sign-in page is open",
  first: "a transfer of first-model work cannot reach 105",
}[mode], {timeout:100000, skip:["first","old"].includes(mode) && beta105.skip}, async t => {
  const {computer, relay} = await bench(t,{agents:true});
  const source = await computer("Studio");
  const old = mode === "old" || mode === "first";
  const dest = await computer("Lab", old ? await beta105.load() : undefined);
  const {main,member} = seedPeerSetup(source.home,relay.url);
  seedPeerSetup(dest.home,relay.url,2);
  const work = box => path.join(box.home,"agents/codex/accounts/account2");
  const id = "ses_transferWait";
  const directory = path.join(source.home,"chats");
  fs.mkdirSync(directory,{recursive:true});
  for (const box of [source,dest]) {
    box.agents.signOut();
    const root = box.agents.root;
    standInCodex(root, {signedIn:box === dest ? "chatgpt" : null});
    Object.assign(box.env,{CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root});
    write(path.join(box.home,"agents/accounts.json"),JSON.stringify([{formatVersion:1},{kind:"codex",id:"account2",label:"Work"}]));
    write(path.join(work(box),"fixture"),"empty");
  }
  seedCodexAuth(work(dest),{type:"chatgpt",email:"work@example.test",planType:"pro"});
  seedCodexSession(source.home,id,{directory,metadata:{kuvo:{chat:directory}}});
  const header = path.join(source.home,"agents/sessions",id,"session.json");
  const entry = readJSON(header);
  if (mode === "first") {
    delete entry.model;
    entry.metadata.kuvo.waitsForModel = true;
  } else {
    entry.model.providerID = provider+"@account2";
  }
  write(header,JSON.stringify(entry));
  const a = source.start(), b = dest.start();
  [source.listener,dest.listener] = await Promise.all([a.ready(),b.ready()]);
  const logs = () => a.log()+"\n"+b.log();
  await until(async () => (await read(source,"moves/places?kind=chat&id="+id)).places.some(p => p.key === member.key && p.ok),logs,30000);
  assert.equal((await send(source,id,"Before")).waits,true);
  await listing(source,id,1);
  const chosen = "?integration=codex-cli%40account2&agents=1";
  const own = mode === "own" && await read(source,"sign-in/start"+chosen,{methodID:"chatgpt",for:id});
  if (mode === "choosing" || mode === "restart") await read(source,"sign-in/start?integration=codex-cli&agents=1",{methodID:"chatgpt",for:id});
  if (mode === "restart") {
    a.child.kill("SIGKILL");
    await a.exited;
    source.listener = await source.start().ready();
    await until(async () => (await read(source,"moves/places?kind=chat&id="+id)).places.some(p => p.key === member.key && p.ok),logs,30000);
  }
  let copied = false;
  t.after(relay.intercept(Buffer.from(main.address,"base64url"),Buffer.from(member.address,"base64url"),() => {
    if (copied || mode === "restart") return false;
    const folder = path.join(source.home,"run/moves");
    if (!fs.existsSync(folder)) return false;
    for (const file of fs.readdirSync(folder).filter(name => /^mov_[\w-]+\.json$/.test(name))) {
      const journal = path.join(folder,file);
      if (fs.existsSync(journal) && readJSON(journal).stage === "copying") {
        copied = true;
        for (const name of ["auth.json","fixture-auth.json"]) fs.unlinkSync(path.join(work(dest),name));
      }
    }
    return false;
  }));
  const reply = await request(source.listener,"POST","kuvo/moves",{kind:"chat",id,to:member.key,receipt:true},headers);
  assert.ok([202,409].includes(reply.status),reply.text);
  const outcome = reply.status === 409 ? {state:"failed",message:reply.json.message} : await until(async () => {
    const result = await read(source,"moves/receipt?id="+reply.json.move.id);
    return ["done","failed"].includes(result.state) && result;
  }, logs,60000);
  const heard = path.join(dest.agents.root,"codex-heard.jsonl");
  const calls = () => fs.existsSync(heard) ? fs.readFileSync(heard,"utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [];
  const turns = () => calls().filter(row => row.message?.method === "turn/start");
  if (mode === "restart") {
    assert.equal(outcome.state,"done",JSON.stringify(outcome));
    await until(async () => (await dest.agents.rows(dest.listener,id)).some(row => row.type === "idle"), logs, 30000);
    assert.equal(turns().length,1);
    assert.equal(calls().find(row => row.pid === turns()[0].pid && row.env)?.env.CODEX_HOME, work(dest));
    return;
  }
  if (mode === "new" || own) {
    assert.equal(outcome.state,"done",JSON.stringify(outcome));
    assert.equal(copied,true);
    if (own) {
      source.agents.go("codex-login-complete");
      await until(async () => {
        const result = await read(source,"sign-in/status"+chosen+"&attempt="+own.attemptID);
        assert.ok(["pending","complete"].includes(result.status),JSON.stringify(result));
        return result.status === "complete";
      }, logs,20000);
      // Retirement can finish after the receipt is visible.
      await until(() => !savedQueue(source.home,id)?.waiting?.length,
        () => JSON.stringify(outcome)+"\n"+logs(),20000);
      const sourceLog = path.join(source.agents.root,"codex-heard.jsonl");
      assert.doesNotMatch(fs.readFileSync(sourceLog,"utf8"),/"method":"turn\/start"/);
    }
    await until(async () => turns().length || (await queue(dest,id)).needs?.account.id === provider+"@account2",logs,20000);
    assert.equal(turns().length,0);
    assert.equal((await state(dest,id)).model.providerID,provider+"@account2");
    assert.equal((await listing(dest,id,1)).items[0].words,"Before");
    await read(dest,"sign-in/action?integration=codex-cli%40account2&agents=1",{action:"addKey",key:"sk-fixture"});
    await until(async () => (await dest.agents.rows(dest.listener,id)).some(row => row.type === "idle"), logs, 30000);
    assert.equal(turns().length, 1);
    assert.equal(calls().find(row => row.pid === turns()[0].pid && row.env)?.env.CODEX_HOME, work(dest));
    return;
  }
  assert.equal(outcome.state,"failed",JSON.stringify({outcome,copied,started:turns().length}));
  assert.match(outcome.message, old ? /update|newer version/i : /finish or cancel/i);
  assert.equal(copied,false);
  assert.equal(turns().length,0);
  assert.equal((await listing(source,id,1)).items[0].words,"Before");
});

for (const legacy of ["source", "destination", null]) {
  test(legacy ? "an idle bot still moves with beta 105 as the " + legacy
    : "an idle bot can move to a computer that needs a sign-in", {
    timeout: 90000, skip: !!legacy && beta105.skip,
  }, async t => {
    const {computer, relay} = await bench(t, {agents:true});
    const old = legacy && await beta105.load();
    const source = await computer("From", legacy === "source" ? old : undefined);
    const dest = await computer("To", legacy === "destination" ? old : undefined);
    const {member} = seedPeerSetup(source.home, relay.url);
    seedPeerSetup(dest.home, relay.url, 2);
    for (const box of [source, dest]) {
      const root = box.agents.root;
      standInCodex(root, {signedIn: box === dest && !legacy ? null : "chatgpt"});
      Object.assign(box.env, {CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root});
    }
    const id = "ses_emptyMove", bot = "bot_idleMove";
    const folder = path.join(source.home, "bots", bot);
    const directory = path.join(folder, "workspace");
    const model = {providerID:provider, id:"gpt-test"};
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Mira",job:"",model,
      look:{color:"sky",shape:"gem",face:"wink"},created:"2026-10-01T09:00:00Z",updated:"2026-10-01T09:00:00Z"}));
    write(path.join(folder,"session"), id);
    write(path.join(folder,"directory"), directory);
    write(path.join(folder,"via"), "bridge");
    write(path.join(directory,"note.txt"), "Still here.");
    seedCodexSession(source.home, id, {directory,metadata:{kuvo:{bot}}});
    const a = source.start(), b = dest.start();
    [source.listener,dest.listener] = await Promise.all([a.ready(),b.ready()]);
    const logs = () => a.log() + "\n" + b.log();
    await until(async () => (await read(source,"moves/places?kind=bot&id="+bot)).places
      .some(p => p.key === member.key && p.ok), logs, 30000);
    const started = await read(source,"moves",{kind:"bot",id:bot,to:member.key,receipt:true},202);
    const outcome = await until(async () => {
      const r = await read(source,"moves/receipt?id="+started.move.id);
      return ["done","failed"].includes(r.state) && r;
    }, logs, 50000);
    assert.equal(outcome.state, "done", JSON.stringify(outcome));
    assert.equal((await state(dest,id)).model.providerID,provider);
    assert.equal((await queue(dest,id)).needs, undefined);
  });
}

test("a message waits for its own sign-in again once another account's is given up", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const id = "ses_givenUp";
  box.seed(id);
  await box.start();
  assert.equal((await send(box, id, "Before")).waits, true);
  const added = await request(box.listener, "POST", "kuvo/agents/api/kuvo/accounts", { provider }, headers);
  const another = added.json.data.providerID;
  const query = "?integration=" + encodeURIComponent(another) + "&agents=1";
  const page = await read(box, "sign-in/start" + query, { methodID: "chatgpt", for: id });
  await read(box, "sign-in/action" + query, { action: "cancel", attempt: page.attemptID });
  await until(async () => (await queue(box, id)).needs?.account.id === provider, () => "Nothing says what it waits for\n" + box.log(), 10000);
});

test("sign-in dates stay with their computer and disappear on renewal", { timeout: 90000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const a = await computer("Studio"), b = await computer("Lab");
  const end = Date.now() + 7 * 86400000;
  const dates = box => path.join(box.env.CLAUDE_CONFIG_DIR, "fixture-login-end");
  for (const [i, box] of [a, b].entries()) {
    seedPeerSetup(box.home, relay.url, i + 1, 2);
    const root = box.agents.root;
    box.env.CLAUDE_CONFIG_DIR = path.join(root, ".claude");
    standInClaude({ root });
    write(dates(box), new Date(end + i * 86400000).toISOString());
  }
  [a.listener, b.listener] = await Promise.all([a.start().ready(), b.start().ready()]);
  const catalog = async box => (await read(box, "accounts/catalog?agents=1&versions=known")).agents;
  const date = rows => rows.find(r => r.id === "claude-code")?.metadata.signInEndsAt;
  const targets = async box => (await read(box, "settings/every-account")).groups.flatMap(g => g.rows)
    .flatMap(r => r.value?.on ?? []).filter(x => x.account === "claude-code");
  const rows = await until(async () => {
    const rows = await catalog(a);
    return date(rows) === end && rows;
  }, "The sign-in end did not reach the catalog", 20000);
  assert.equal(rows.find(r => r.id === "antigravity").metadata.signInEndsAt, undefined);
  for (const box of [a, b]) {
    await until(async () => {
      const on = await targets(box);
      return on.length === 2 && on.find(x => !!x.here === (box === a))?.signInEnd?.latest === end &&
        on.find(x => !!x.here === (box === b))?.signInEnd?.latest === end + 86400000;
    }, "The computers' separate sign-in windows did not arrive", 30000);
  }
  // Same account, replaced credentials. An older CLI no longer reports a date.
  fs.unlinkSync(dates(a));
  fs.unlinkSync(path.join(a.env.CLAUDE_CONFIG_DIR, ".credentials.json"));
  seedClaudeAuth(a.agents.root, a.env.CLAUDE_CONFIG_DIR);
  await read(a, "agents/api/integration?fresh=1");
  for (const box of [a, b]) {
    await until(async () => {
      const on = await targets(box);
      return on.length === 2 && !on.find(x => !!x.here === (box === a))?.signInEnd &&
        on.find(x => !!x.here === (box === b))?.signInEnd?.latest === end + 86400000;
    }, "A previous sign-in's date remained after renewal", 30000);
  }
});

test("one blocked account gives one bell entry across a wake and a watch", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const ids = ["ses_due", "ses_check"];
  for (const id of ids) {
    box.seed(id);
    const folder = path.join(box.home, "wakes", id);
    write(path.join(folder, "session"), id);
    write(path.join(folder, "directory"), box.home);
    if (id === ids[0]) write(path.join(folder, "wakes", "1700000000-Start1"), "Scheduled");
    else {
      const next = Math.floor(Date.now() / 1000) + 3600;
      const alert = { id: "aftercheck", sum: "2/kept", message: "Watch alert", next };
      for (const [part, value] of [["every","5m"], ["check","echo unchanged"], ["note","Watch"], ["next",String(next)],
        ["pending-v1.json",JSON.stringify(alert)]]) write(path.join(folder, "watches/Watch1", part), value);
    }
  }
  await box.start();
  const notices = async () => (await read(box, "notices")).notices.filter(row => ids.includes(row.notice.data?.session));
  for (const id of ids) assert.equal((await listing(box, id, 1)).needs.account.id, provider);
  await until(async () => (await notices()).length > 0, "Missing bell entry");
  await box.stop();
  // Move the saved notice back to last night while the computer is off.
  const file = path.join(box.home, "run/notices/told.json");
  const history = readJSON(file);
  for (const row of history) row.at -= 12 * 3600000;
  write(file, JSON.stringify(history));
  await box.start();
  const stream = await openLine(box.listener, "", "kuvo/setup/notices/events", headers, 20000);
  t.after(() => stream.close());
  const frames = stream.frames();
  const bell = async () => (await frames.next()).value.notices.filter(row => ids.includes(row.notice.data?.session));
  assert.equal((await bell()).length, 1, "The pending notice did not survive overnight");
  for (const id of ids) assert.equal((await listing(box, id, 1)).needs.account.id, provider);
  assert.equal((await notices()).length, 1);
  assert.equal(box.sent("turn/start").length, 0);
  signIn(box);
  for (const id of ids) await box.idles(id);
  while ((await bell()).length) { /* wait for the removal event */ }
  assert.equal(box.sent("turn/start").length, 2);
});

test("an expired login reported only in Claude's final error holds the turn", { timeout: 60000 }, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  const id = "ses_endedLogin";
  box.seed(id);
  box.script("Begin", [result(["$UUID"], "error_during_execution", { result: "Login reached its time limit · Run /login" })]);
  await box.start();
  await send(box, id, "Begin");
  const rows = await box.idles(id);
  assert.equal(rows.find(r => r.type === "idle").error?.type, "signin");
  await until(async () => (await queue(box, id)).needs?.why === "ended", "No sign-in hold");
  await until(async () => (await read(box, "notices")).notices.some(row =>
    row.notice.data?.session === id && row.notice.category === "blocked"), "No blocked notice");
});

test("a saved Grok Build key has its own sign-in end until replacement", { timeout: 60000 }, async t => {
  const box = await scriptedCodex({ signedIn: null });
  t.after(() => box.close());
  const { writeStandInCursorSdk, resolveCursorBun } = await import("./cursor.mjs");
  box.env.KUVO_CURSOR_BUN = resolveCursorBun(box.root);
  writeStandInCursorSdk(box.home, box.root);
  const file = path.join(box.home, "agents/cursor/auth.json");
  const replace = apiKeyExpiresAtMs => write(file, JSON.stringify({ version: 1, apiKey: "fixture", apiKeyExpiresAtMs }));
  const end = Date.now() + 7 * 86400000;
  replace(end);
  await box.start();
  const account = async () => (await read(box, "agents/api/integration?fresh=1")).data.find(r => r.id === "cursor").metadata;
  assert.equal((await account()).signInEndsAt, end);
  replace(Date.now() - 1);
  assert.equal((await account()).signInEnded, true);
  replace(undefined);
  const renewed = await account();
  assert.equal(renewed.signInEndsAt, undefined);
  assert.equal(renewed.signInEnded, false);
});
