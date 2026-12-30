// Real residents and their encrypted mail. Only the relay, clock, account and rented machine stand in.
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { accountStandIn } from "./account-stand-in.mjs";
import { boxBinary, boxCommand, readJSON, relayAddress, until } from "./adapter.mjs";
import { bench, previousDebugBox } from "./bench.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";

const desktop = { "x-kuvo-from": "mac" };
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN;
const polling = process.env.KUVO_TEST_POLLING_ACCOUNT_BOX;
const address = box => relayAddress(Buffer.from(readJSON(path.join(box.box.home, "run/link.json")).secret, "base64url"));
const fences = (relay, since, from) => relay.delivered.slice(since).filter(packet =>
  packet.from.equals(from) && packet.to.equals(from) && packet.payload.subarray(0, 11).equals(Buffer.from("kuvo-fence:")));

async function setup(t, { pollingMember, extraMember = false, handover = false, speed = 55 } = {}) {
  const frames = [];
  const rental = { id: "sbx_asleep", answer: (method, path) => {
    if (method === "GET" && path === "/v1/rentals/sbx_asleep") return rental.view;
    if (method === "GET" && path.startsWith("/v1/rentals/sbx_erased")) {
      return {...rental.view, phase:"deleted", paid:false, revoke:true, computerKey:null};
    }
    if (method === "GET" && path.startsWith("/v1/rentals/sbx_live")) return rental.view;
  } };
  const service = await accountStandIn(t, rental);
  const { computer, leases, relay } = await bench(t, { presenceEvents: true, handover });
  const open = async (name, main, older) => {
    const box = await computer(name, older ? await previousDebugBox(older) : undefined, () => ({
      KUVO_TEST_ACCOUNT_URL: service.url, KUVO_TEST_RENTAL_BROKER: "1", KUVO_TEST_RELAY_TRAFFIC: "1",
      KUVO_TEST_ACCOUNT_SPEED: String(speed),
    }));
    if (main) {
      const invite = await main.ask("POST", "kuvo/computers/add/code", {}, desktop);
      assert.equal(invite.status, 201, invite.text);
      const joined = await box.join(invite.json.code);
      assert.equal(joined.code, 0, joined.log);
    }
    const start = () => {
      const run = box.start();
      createInterface({ input: run.child.stderr }).on("line", line => {
        const match = line.match(/^relay-frame (account\w+|planHint) (\d+)/);
        if (match) frames.push({ name, kind: match[1], bytes: Number(match[2]) });
      });
      return run;
    };
    const run = start();
    let ask = box.connect(await run.ready());
    const restart = async () => { ask = box.connect(await start().ready()); };
    const key = (await ask("GET", "kuvo/setup")).json.you.key;
    const rows = async () => (await ask("GET", "kuvo/computers")).json.computers;
    const sandbox = async () => (await rows()).find(row => row.sandbox)?.sandbox;
    const call = async (method, path, body, status = 200) => {
      const response = await ask(method, "kuvo/account/" + path, body, desktop);
      assert.equal(response.status, status, response.text);
      return response.json;
    };
    if (main) await until(async () => (await rows()).some(row => row.key === main.key && row.reach === "connected" && row.features?.includes("account.plans")), name + " heard the main");
    if (main && !older) {
      // Presence can arrive first. Finish receiving the sign-in before measuring
      // the purchase, otherwise the initial copy can count as a paid update.
      const dir = path.join(box.home, "run/account");
      await until(() => {
        const file = existsSync(dir) && readdirSync(dir).find(name => name.endsWith(".rentals.json"));
        if (!file) return false;
        const copy = JSON.parse(readFileSync(path.join(dir, file), "utf8"));
        return copy.owner === main.key && copy.signed_in && copy.rows?.length === 0;
      }, name + " received the initial sign-in");
    }
    return { box, run, ask, key, rows, sandbox, call, restart };
  };
  const main = await open("Main");
  const { challengeId } = await main.call("POST", "signin/start", { email:"test@example.invalid" }, 202);
  await main.call("POST", "signin/verify", { challengeId, code:"ABCD1234" });
  const guest = await open("Sandbox", main);
  const member = await open("Laptop", main, pollingMember);
  const third = await open("Desk", main);
  const all = [main, member, third];
  if (extraMember) all.push(await open("Office", main));
  const mark = () => { service.requests.length = frames.length = 0; };
  const sent = (kind, name) => frames.filter(row => row.kind === kind && (!name || row.name === name)).length;
  const count = label => {
    const calls = route => service.requests.filter(request => request.route === route).length;
    const summary = {
      lists: calls("GET /v1/subscriptions"), hints: calls("POST /v1/signin/holder"), me: calls("GET /v1/me"),
      prices: calls("GET /v1/availability"),
      rentals: service.requests.filter(r => r.route.startsWith("GET /v1/rentals/")).length, notices: sent("planHint"),
      // Betas report account calls as "other". Count the holder's replies for that case.
      ...(pollingMember ? {
        answers: sent("accountAnswer"),
        answerBytes: frames.filter(f => f.kind === "accountAnswer").reduce((n, f) => n + f.bytes, 0),
      } : {
        asks: sent("accountCall"), bytes: frames.reduce((n, f) => n + f.bytes, 0),
      }),
    };
    t.diagnostic(label + " " + JSON.stringify(summary));
    return summary;
  };
  const buy = async () => {
    await guest.run.stop();
    mark();
    const { id } = await member.call("POST", "holds", { plan:"pro", billing:"monthly" }, 201);
    rental.view = { setupId:(await main.ask("GET", "kuvo/setup")).json.setup, holdId:id, paid:true, joined:true, computerKey:guest.key };
    service.pay(id);
    service.ready(guest.key);
    service.setSleeping(true);
    assert.equal((await member.call("GET", "holds/" + id)).state, "paid");
    for (const box of all) await until(async () => (await box.sandbox())?.state === "ready", "ready on all computers");
    // Include the initial price requests in the purchase, even when they finish after the row appears.
    await until(() => service.requests.filter(r => r.route === "GET /v1/availability").length >= all.length
      && sent("accountAnswer") >= all.length + 1, "initial prices");
    return "sub-" + id;
  };
  return { service, main, member, third, all, mark, sent, count, buy, leases, relay, frames };
}

test("a sign-in announcement crossing the session read does not disqualify its sender", async t => {
  const { main, member, relay, mark, sent } = await setup(t, {speed:1});
  const dir = path.join(member.box.home, "run/account");
  const saved = path.join(dir, readdirSync(dir).find(name => name.endsWith(".rentals.json")));
  await main.call("DELETE", "sessions/session-1", undefined, 204);
  await until(() => readJSON(saved).signed_in === false, "the member received the sign-out");

  // Let the member ask while the holder's first signed-in announcement is
  // still in transit. Deliver the announcement before delivering that request.
  const hints = [], requests = [];
  const announce = relay.intercept(address(main), address(member), packet => hints.push(packet) > 0);
  const { challengeId } = await main.call("POST", "signin/start", { email:"test@example.invalid" }, 202);
  await main.call("POST", "signin/verify", { challengeId, code:"ABCD1234" });
  await until(() => readJSON(saved).signed_in === false && hints.length, "held the announcement");
  mark();
  const ask = relay.intercept(address(member), address(main), packet => requests.push(packet) > 0);
  const pending = member.ask("GET", "kuvo/account/me", undefined, desktop);
  await until(() => sent("accountCall", "Laptop") && requests.length, "the member asked for its session");
  ask();
  announce();
  for (const packet of hints) relay.replay(packet);
  await until(() => readJSON(saved).signed_in, "received the same holder's new digest and rows");
  for (const packet of requests) relay.replay(packet);
  const response = await pending;
  assert.equal(response.status, 200, response.text);
  assert.equal(response.json.sessionId, "session-1");
});

test("the recovered holder can become main during a session read", async t => {
  const { main, member, third, relay, mark, sent } = await setup(t, { handover:true, speed:1 });
  const { challengeId } = await member.call("POST","signin/start",{email:"test@example.invalid"},202);
  const { sessionId } = await member.call("POST","signin/verify",{challengeId,code:"ABCD1234"});
  const { epoch } = (await main.ask("GET","kuvo/setup")).json;
  await until(() => readSetup(path.join(member.box.home,"run/link.json")).leadership?.[epoch], "member may take over");
  assert.equal((await third.call("GET","me")).sessionId, sessionId);
  // Only the request from Desk to Laptop is held. Main can complete the
  // handover to Laptop while Desk waits for the same holder's answer.
  mark();
  const mail = [];
  const resume = relay.intercept(address(third), address(member), packet => mail.push(packet) > 0);
  const reading = third.ask("GET","kuvo/account/me",undefined,desktop);
  await until(() => sent("accountCall","Desk") && mail.length, "held the session read");
  const moved = await main.ask("POST","kuvo/setup/handover",{primary:member.key,epoch},desktop,30000);
  assert.equal(moved.status,202,moved.text);
  await until(async () => (await third.ask("GET","kuvo/setup")).json.primary?.key === member.key, "reader knows new main");
  resume();
  for (const packet of mail) relay.replay(packet);
  const response = await reading;
  assert.equal(response.json.sessionId,sessionId,response.text);
});

test("an earlier delivery failure cannot offer sign-in while the holder answers this session read", async t => {
  const { main, member, relay, mark, sent } = await setup(t, {speed:1});
  const from = address(member), to = address(main);
  const earlier = relay.delivered.find(packet => packet.from.equals(from) && packet.to.equals(to));
  const back = relay.disconnect(to);
  await until(async () => (await member.rows()).some(row => row.key === main.key && row.reach === "away"),
    "the laptop knows the holder is away");
  // Let the reconnect reach the relay, with its welcome still withheld.
  await until(() => relay.connections().whose.includes(null), "the holder is ready to reconnect", 30000);
  const held = [];
  const hold = packet => held.push(packet) > 0;
  const echoes = relay.intercept(from, from, hold);
  const calls = relay.intercept(from, to, hold);
  const quiet = relay.pause(to, from);
  mark();
  const since = relay.delivered.length;
  const reading = member.ask("GET", "kuvo/account/me", undefined, desktop);
  await until(() => sent("accountCall", "Laptop") && held.some(packet => packet.to.equals(to)), "session read in flight");
  // Fail the earlier mail before the relay sees this read's opening echo.
  assert.ok(!relay.has(to));
  relay.replay(earlier);
  back();
  await until(() => relay.has(to), "holder back");
  echoes();
  calls();
  quiet();
  for (const packet of held) relay.replay(packet);
  const answer = await reading;
  assert.equal(answer.json.sessionId, "session-1", answer.text);
  assert.equal(answer.json.action, undefined);
  assert.equal(sent("accountCall", "Laptop"), 1);
  const bytes = fences(relay, since, from).map(packet => 17 + packet.payload.length);
  t.diagnostic("Session correlation, bytes sent to the relay and echoed back: " + bytes.join(" + "));
  assert.deepEqual(bytes, [44, 44]);
});

test("an offline holder offers recovery as soon as the relay confirms this session read failed", async t => {
  const { main, member, relay, mark, sent } = await setup(t, {speed:1});
  const from = address(member), to = address(main);
  await main.run.stop();
  await until(async () => !relay.has(to) && (await member.rows()).some(row => row.key === main.key && row.reach === "away"),
    "holder switched off and listed away");
  mark();
  let failedAt;
  const stop = relay.intercept(from, to, packet => {
    relay.replay(packet); // The relay writes Unreachable synchronously for the offline address.
    failedAt ??= performance.now();
    return true;
  });
  const answer = await member.ask("GET", "kuvo/account/me", undefined, desktop);
  const elapsed = performance.now() - failedAt;
  stop();
  t.diagnostic("Relay refusal to sign-in offer: " + elapsed.toFixed(1) + " ms");
  assert.equal(answer.json.reason, "holder_away", answer.text);
  assert.equal(answer.json.action.route, "kuvo/account/signin/start");
  assert.ok(elapsed < 750);
  assert.equal(sent("accountCall", "Laptop"), 1);
});

test("a missed account reply gets one repeat and a connected holder never offers recovery", async t => {
  const { main, member, relay, mark, count, sent, frames, service } = await setup(t, {speed:1});
  const read = () => member.ask("GET", "kuvo/account/me", undefined, desktop);
  mark();
  let lost = 0;
  const resume = relay.intercept(address(main), address(member), () => ++lost > 0);
  const pending = read();
  await until(() => lost && sent("accountAnswer", "Main"), "the first answer was lost");
  resume();
  const response = await pending;
  assert.equal(response.status, 200, response.text);
  assert.equal(response.json.sessionId, "session-1");
  await until(() => sent("accountAnswer", "Main") === 2 && sent("accountCall", "Laptop") === 2, "both exchanges were counted");
  const repeat = ["accountCall", "accountAnswer"].map(kind => frames.filter(frame => frame.kind === kind)[1].bytes);
  t.diagnostic("repeat bytes " + repeat.join(" + "));
  assert.ok(repeat[0] + repeat[1] < 750);
  const retry = count("one lost answer");
  assert.equal(retry.asks, 2);
  assert.equal(retry.hints, 1);
  assert.ok(retry.bytes < 1500);

  mark();
  const release = relay.pause(address(main), address(member));
  const missed = await read();
  release();
  assert.equal(missed.status, 503);
  assert.equal(missed.json.reason, "account_unavailable", missed.text);
  assert.equal(missed.json.action, undefined);
  assert.equal(count("two lost answers").asks, 2);

  // A real refusal from the connected computer is already an answer.
  mark();
  service.omit("email", true);
  const refused = await read();
  assert.equal(refused.status, 503);
  assert.equal(refused.json.reason, "account_unavailable", refused.text);
  assert.equal(service.requests.filter(r => r.route === "GET /v1/me").length, 1);
});

test("reconnecting to the relay cannot turn a saved absence into a sign-in offer", async t => {
  const { main, member, relay } = await setup(t, {speed:1});
  const restore = relay.disconnect(address(main));
  const away = path.join(member.box.home, "run/peer-reach.json");
  await until(() => existsSync(away) && readJSON(away)[main.key], "the relay reported the holder away");
  const resume = relay.pause(address(main), address(member));
  restore();
  await until(() => relay.has(address(main)), "holder reconnected");
  const pending = await member.ask("GET", "kuvo/account/me", undefined, desktop);
  resume();
  assert.notEqual(pending.json.reason, "holder_away", pending.text);
  assert.equal(pending.json.action, undefined);
});

test("a sleeping sandbox and three quiet computers ask nothing about plans for an hour", { timeout: 140000 }, async t => {
  const { service, member, all, mark, count, buy, relay } = await setup(t);
  const sub = await buy();
  const paid = count("paid");

  mark();
  const beforePage = relay.delivered.length;
  assert.equal((await member.call("GET", "subscriptions")).subscriptions[0].id, sub);
  const page = count("page");

  mark();
  // Over an hour on the account clock and a full minute on the real relay clock.
  await delay(66000);
  const quiet = count("quiet");
  assert.equal(quiet.lists, 0);
  assert.equal(paid.asks, 6);
  assert.ok(paid.lists <= 2 && paid.bytes < 12000);
  assert.deepEqual([page.lists, page.me, page.asks, page.notices], [1, 0, 1, 0]);
  assert.ok(page.bytes < 2000);
  assert.ok(quiet.me >= 11 && quiet.me <= 13, "five-minute credential checks");
  assert.equal(service.requests.length, quiet.me, "only credential checks");
  assert.equal(quiet.hints, 0);
  assert.equal(quiet.rentals, 0);
  assert.equal(quiet.asks, 0);
  for (const box of all) assert.equal(fences(relay, beforePage, address(box)).length, 0, "no delivery echoes for plans or the quiet hour");
  mark();
  await member.call("POST", "subscriptions/" + sub + "/change", { plan:"max", billing:"monthly" });
  for (const box of all) await until(async () => (await box.sandbox())?.plan === "max", "all see upgrade");
  await member.call("POST", "subscriptions/" + sub + "/cancel", {});
  for (const box of all) await until(async () => (await box.sandbox())?.status === "scheduled_cancel", "all see cancellation");
  await until(() => service.requests.filter(r => r.route === "GET /v1/availability").length >= all.length, "prices after the quiet hour");
  const changes = count("changed");
  // Reading Computers after the hour also refreshes prices once per viewer.
  assert.equal(changes.prices, all.length);
  assert.ok(changes.asks <= 6 + all.length - 1);
  assert.ok(changes.rentals <= 2, "each action checks enrollment at most once");
  assert.ok(changes.bytes < 10000);
  // A change outside Kuvo appears without any Plans page on any computer.
  service.endRental();
  for (const box of all) await until(async () => {
    const row = await box.sandbox();
    return !row || row.state === "ended";
  }, "plan ended");
  service.ready();
  for (const box of all) await until(async () => (await box.sandbox())?.state === "ready", "new service revision");

  await member.call("DELETE", "sessions/session-1", undefined, 204);
  for (const box of all) await until(async () => !await box.sandbox(), "all see sign-out");
});

test("a quiet holder remembers two erased disks across restart and leaves three live rentals alone", {timeout:140000}, async t => {
  const { service, main, buy, mark, count } = await setup(t);
  await buy();
  for (const n of [1, 2]) {
    service.anotherSandbox("sbx_live" + n);
    service.anotherSandbox("sbx_erased" + n, true);
  }
  mark();
  await main.call("GET", "subscriptions");
  const erased = () => service.requests.filter(r => r.route.startsWith("GET /v1/rentals/sbx_erased"));
  await until(() => new Set(erased().map(r => r.route)).size === 2, "both erasures confirmed", 15000);
  await until(() => service.requests.filter(r => r.route === "GET /v1/me").length >= 3, "another session check", 22000);
  const initial = count("three live, two erased");
  await main.run.stop();
  mark();
  await main.restart();
  await until(() => service.requests.filter(r => r.route === "GET /v1/me").length >= 2, "restart complete", 18000);
  const restart = count("restart");
  mark();
  // Measure twelve five-minute checks at 55 times normal speed.
  await delay(66000);
  const quiet = count("five rentals for an hour");
  assert.deepEqual([initial.rentals, restart.rentals, quiet.rentals], [2, 0, 0]);
  assert.ok(quiet.me >= 11 && quiet.me <= 13);
  assert.equal(service.requests.length, quiet.me);
  assert.equal(quiet.asks, 0);
});

test("sleep and wake each cost one read and one update per online member", { timeout: 70000 }, async t => {
  const { service, main, buy, mark, sent, count } = await setup(t, { extraMember: true });
  await buy();
  mark();
  service.anotherSandbox();
  await main.call("GET", "subscriptions");
  await until(() => sent("accountAnswer") >= 3, "the second sandbox reached all members");
  for (const sleeping of [false, true]) {
    mark();
    service.setSleeping(sleeping);
    await main.call("GET", "subscriptions");
    await until(() => sent("accountAnswer") >= 3, "every member received the sleep change", 15000);
    const change = count(sleeping ? "sleep" : "wake");
    assert.deepEqual([change.lists, change.asks], [1, 3]);
    assert.ok(change.bytes < 5000);
    assert.equal(change.rentals, 0);
  }
});

const versions = [["previous", previous ?? polling]];
if (previous && polling && polling !== previous) versions.push(["earlier", polling]);
for (const [label, old] of versions) {
  test(`a polling holder answers Plans and keeps the account on upgrade (${label})`, { skip: !old, timeout: 90000 }, async t => {
    const service = await accountStandIn(t);
    const { computer } = await bench(t);
    const config = () => ({ KUVO_TEST_ACCOUNT_URL: service.url });
    const main = await computer("Main", await previousDebugBox(old), config);
    const member = await computer("Laptop", undefined, config);
    const run = main.start();
    const holder = main.connect(await run.ready());
    const call = async (client, method, path, body, status = 200) => {
      const response = await client(method, "kuvo/account/" + path, body, desktop);
      assert.equal(response.status, status, response.text);
      return response.json;
    };
    const { challengeId } = await call(holder, "POST", "signin/start", { email:"test@example.invalid" }, 202);
    await call(holder, "POST", "signin/verify", { challengeId, code:"ABCD1234" });
    const { id } = await call(holder, "POST", "holds", { plan:"pro", billing:"monthly" }, 201);
    service.pay(id);
    service.ready();
    const invite = await holder("POST", "kuvo/computers/add/code", {}, desktop);
    assert.equal(invite.status, 201, invite.text);
    const joined = await member.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    const laptop = member.connect(await member.start().ready());
    const rental = async client => (await client("GET","kuvo/computers")).json.computers.find(row => row.sandbox)?.sandbox;
    await until(async () => (await rental(laptop))?.state === "ready", "the member reads the beta holder on connection");
    const sub = (await call(laptop, "GET", "subscriptions")).subscriptions[0];
    await call(laptop, "POST", "subscriptions/" + sub.id + "/cancel", {});
    await until(async () => (await rental(holder))?.status === "scheduled_cancel", "the beta holder sees cancellation");
    assert.equal((await call(laptop, "GET", "subscriptions")).subscriptions[0].status, "scheduled_cancel");
    await run.stop();
    const updated = main.connect(await main.start(boxBinary()).ready());
    await until(async () => (await rental(updated))?.status === "scheduled_cancel", "the updated main kept the plan");
    assert.equal((await call(updated, "GET", "me")).account.email, "test@example.invalid");
    assert.equal(service.signIns, 1);
  });

  test(`a polling member gets the holder's copy even after a cancellation (${label})`, { skip: !old, timeout: 90000 }, async t => {
    const { member, main, mark, count, buy } = await setup(t, { pollingMember: old });
    const sub = await buy();
    const features = (await main.rows()).find(row => row.key === member.key).features;
    assert.ok(features.includes("account.plans"));
    mark();
    // Give a polling beta two ten-second standby intervals. The 0.8.0
    // release uses the holder's digest and needs no standby requests.
    await delay(21000);
    const quiet = count("old");
    assert.equal(quiet.lists, 0);
    assert.equal(quiet.notices, 0);
    if (features.includes("line.plan-hint")) {
      assert.deepEqual([quiet.answers,quiet.answerBytes],[0,0]);
    } else {
      assert.ok(quiet.answers >= 2 && quiet.answers <= 3);
      assert.ok(quiet.answerBytes > 0 && quiet.answerBytes < 4000);
    }
    await main.call("POST", "subscriptions/" + sub + "/cancel", {});
    await until(async () => (await member.sandbox())?.status === "scheduled_cancel", "old member sees the cancellation", 15000);
  });
}

test("a paid sandbox joins and appears when ready 55 seconds after payment", { timeout: 100000 }, async t => {
  const sandbox = await rentedSandbox(t);
  const { computer } = await bench(t);
  const studio = await computer("Studio", undefined, () => ({ ...sandbox.mainEnv, KUVO_TEST_INVITATIONS:"0", KUVO_TEST_ACCOUNT_SPEED:"30" }));
  const guest = await computer("Guest", undefined, () => sandbox.guestEnv, { canonical:true });
  const main = studio.connect(await studio.start().ready());
  await sandbox.rent(main);
  const paid = performance.now();
  // The open checkout reads its payment once. No further requests from Plans.
  assert.equal((await main("GET", "kuvo/account/holds/checkout-1", undefined, desktop)).json.state, "paid");
  const state = async () => (await main("GET", "kuvo/computers")).json.computers.find(row => row.sandbox)?.sandbox.state;
  await until(async () => await state() === "starting", "the paid sandbox is getting ready");
  const joined = await guest.command(["install", "--rental-join"]);
  assert.equal(joined.code, 0, joined.log);
  assert.ok((await main("GET", "kuvo/setup")).json.computers.some(row => row.key === sandbox.rental.key));
  // The service reports that provisioning finished 55 seconds after payment.
  await delay(55000 - (performance.now() - paid));
  sandbox.service.ready(sandbox.rental.key);
  await until(async () => await state() === "ready", "the enrolled sandbox appears ready", 6500);
  t.diagnostic("Paid to joined and ready in " + Math.round(performance.now() - paid) + " ms");
  await until(() => sandbox.rental.joined, "the service heard about the join");
  // The list can lose its export window before the provider accepts removal.
  // Acceptance changes only the connection revision, never the ended row.
  sandbox.service.endRental();
  assert.equal((await main("GET", "kuvo/account/subscriptions", undefined, desktop)).status, 200);
  const after = sandbox.service.requests.length;
  await until(() => sandbox.service.requests.slice(after).some(r => r.route === "GET /v1/rentals/sbx_fixture"),
    "the first check sees removal is still pending", 12000);
  assert.ok((await main("GET", "kuvo/setup")).json.computers.some(row => row.key === sandbox.rental.key));
  sandbox.rental.revoked = true;
  await until(async () => !(await main("GET", "kuvo/setup")).json.computers.some(row => row.key === sandbox.rental.key),
    "the installer removes a revoked rental on the next resting check", 20000);
});

test("a recovered holder can sign out after the former main comes back", { timeout: 80000 }, async t => {
  const { service, main, member, third, all, buy } = await setup(t);
  const sub = await buy();
  await main.run.stop();
  const { challengeId } = await member.call("POST", "signin/start", { email:"test@example.invalid" }, 202);
  const { sessionId } = await member.call("POST", "signin/verify", { challengeId, code:"ABCD1234" });
  assert.equal(sessionId, "session-2");
  await member.call("POST", "subscriptions/" + sub + "/cancel", {});
  await until(async () => (await third.sandbox())?.status === "scheduled_cancel", "holder lookup recovers");
  await main.restart();
  await until(async () => (await main.sandbox())?.status === "scheduled_cancel", "the returning main sees cancellation");
  await member.call("DELETE", "sessions/" + sessionId, undefined, 204);
  for (const box of all) await until(async () => !await box.sandbox(), "the recovered holder cleared all copies");
});

test("a crash after deleting the credential cannot resurrect the saved account", async t => {
  const { main, member, buy } = await setup(t);
  await buy();
  const dir = path.join(main.box.home, "run/account");
  const file = path.join(dir, readdirSync(dir).find(name => name.endsWith(".rentals.json")));
  const before = readFileSync(file);
  await member.run.stop();
  await main.call("DELETE", "sessions/session-1", undefined, 204);
  await main.run.stop();
  writeFileSync(file, before); // The credential deletion reached disk, the rental write didn't.
  await main.restart();
  await member.restart();
  for (const box of [main, member]) await until(async () => !await box.sandbox(), "old rows forgotten");
});

test("a member away through sign-out follows a new main", {timeout:80000}, async t => {
  const { main, member, third, buy, leases } = await setup(t, { handover:true });
  await buy();
  const setupId = (await main.ask("GET","kuvo/setup")).json.setup;
  await third.run.stop();
  await main.call("DELETE", "sessions/session-1", undefined, 204);
  await main.run.stop();
  leases.advance(125000);
  for (const box of [member, third]) writeFileSync(path.join(box.box.home,"run/test-setup-clock.json"), JSON.stringify({offset:125000}));
  await until(() => leases.leaseFor(setupId)?.holder === member.key, "new main", 30000);
  await third.restart();
  await until(async () => !await third.sandbox(), "the new main confirms sign-out", 20000);
});

test("a beta recovering while main is away keeps serving a current member", {skip:!previous,timeout:120000}, async t => {
  const { main, member, third, buy } = await setup(t, { pollingMember:previous });
  const sub = await buy();
  await main.run.stop();
  const { challengeId } = await member.call("POST","signin/start",{email:"test@example.invalid"},202);
  const { sessionId } = await member.call("POST","signin/verify",{challengeId,code:"ABCD1234"});
  assert.equal(sessionId, "session-2");
  await member.call("POST","subscriptions/" + sub + "/cancel",{});
  await until(async () => (await third.sandbox())?.status === "scheduled_cancel", "the beta holds the account", 80000);
  await main.restart();
  await until(async () => (await main.sandbox())?.status === "scheduled_cancel", "the beta still holds the account", 20000);
});

const ledger = box => {
  const dir = path.join(box.home, "run/account");
  if (!existsSync(dir)) return;
  const files = readdirSync(dir);
  const name = files.find(name => name.endsWith(".places.json")) ?? files.find(name => name.endsWith(".enrolled.json"));
  return name && path.join(dir, name);
};
const accountFile = box => ledger(box)?.replace(/\.(places|enrolled)\.json$/, ".json");

for (const stage of ["third main", "admitted guest", "lost offer", "second guest", "removed destination", "rolled-back destination", "rollback", "buyer update", "open rollback", "recovered sign-in", "delayed cancellation", "delayed offer", "older main", "provisional holder"]) test(
  "an interrupted rental delivery survives " + (/^[ao]/.test(stage) ? "an " : "a ") + stage,
  { timeout:120000, skip:["rollback", "buyer update", "open rollback", "rolled-back destination", "older main"].includes(stage) && !previous }, async t => {
    const { mainEnv, guestEnv, rent, rental, service } = await rentedSandbox(t);
    const { computer, leases, relay } = await bench(t, {handover:true});
    const legacy = ["rollback", "buyer update", "open rollback", "rolled-back destination", "older main"].includes(stage) ? await previousDebugBox(previous) : undefined;
    const config = () => mainEnv;
    const a = await computer("Shop", undefined, config);
    const b = await computer("Home", undefined, config);
    const guest = await computer("Guest", undefined, () => guestEnv, {canonical:true});
    const start = async (pc, binary) => {
      const run = pc.start(binary);
      const ask = pc.connect(await run.ready());
      return {run, ask, box:pc, setup:async () => (await ask("GET","kuvo/setup")).json};
    };
    let shop = await start(a, stage === "buyer update" ? legacy : undefined);
    const add = async pc => {
      const invite = await shop.ask("POST","kuvo/computers/add/code",{},desktop);
      const {setup} = await shop.setup();
      await until(() => leases.leaseFor(setup), "main lease");
      const added = await pc.join(invite.json.code);
      assert.equal(added.code, 0, added.log);
      return start(pc);
    };
    let home = await add(b);
    const c = ["third main", "admitted guest", "lost offer", "second guest", "removed destination", "rolled-back destination"].includes(stage) && await add(await computer("Studio", undefined, config));
    const handover = async (from, to) => {
      const {epoch} = await from.setup();
      const primary = (await to.setup()).you.key;
      await until(() => readSetup(path.join(to.box.home,"run/link.json")).leadership?.[epoch], "leadership certificate");
      const moved = await from.ask("POST","kuvo/setup/handover",{primary,epoch},desktop,30000);
      assert.equal(moved.status, 202, moved.text);
      await until(async () => (await to.setup()).primary?.key === primary, "next main", 25000);
    };
    const install = async (holder, joining = guest.command(["install","--rental-join"])) => {
      await until(() => rental.joined, "the final holder enrolled the paid guest", 25000);
      const installed = await joining;
      assert.equal(installed.code, 0, installed.log);
      assert.equal((await holder.setup()).computers.filter(row => row.key === rental.key).length, 1);
      assert.equal(rental.claims, 1);
    };
    const hold = await rent(shop.ask,{pay:false, count:stage === "second guest" ? 2 : undefined});
    const first = ledger(a);
    const signIn = accountFile(a);
    if (["recovered sign-in", "delayed cancellation", "delayed offer", "older main", "provisional holder"].includes(stage)) {
      await until(async () => (await home.ask("GET","kuvo/account/me",undefined,desktop)).json?.account?.email === "test@example.invalid", "member saw sign-in");
      await shop.run.stop();
      const signin = async (route, body) => (await home.ask("POST","kuvo/account/signin/"+route,body,desktop)).json;
      const {challengeId} = await signin("start",{email:"test@example.invalid"});
      const replacement = await signin("verify",{challengeId,code:"ABCD1234"});
      assert.equal(replacement.sessionId,"session-2");
      service.pay(hold);
      // The original buyer remains setup main. Home keeps the recovered
      // session and must receive the purchase alone.
      shop = await start(a);
      await until(() => !existsSync(signIn), "buyer retired the invalid session");
      await until(() => ledger(b) && readJSON(ledger(b)).checkouts?.length, "the holder has the purchase",25000);
      if (stage === "older main") {
        await shop.run.stop();
        shop = await start(a,legacy);
        await until(() => leases.leaseFor(rental.setup), "earlier main holds the lease");
        assert.equal((await home.setup()).primary.key,(await shop.setup()).you.key);
      }
      if (stage === "delayed offer") {
        const invites = () => Object.keys(readSetup(path.join(a.home,"run/link.json")).installerInvites ?? {});
        const before = new Set(invites());
        const blocked = [];
        const release = relay.intercept(address(shop), address(home), packet => blocked.push(packet) > 0);
        try {
          rental.key = Buffer.alloc(32,9).toString("base64url");
          await until(() => invites().some(id => !before.has(id)) && blocked.length,
            "the main issued the offer but the reply is in transit", 20000);
          const me = await home.ask("GET","kuvo/account/me",undefined,desktop,3000);
          assert.equal(me.json.sessionId,"session-2");
          assert.equal(rental.bound,undefined);
        } finally {
          release();
          for (const packet of blocked) relay.replay(packet);
        }
        await until(() => rental.bound?.invitation, "the holder bound the invitation");
        return;
      }
      if (stage === "provisional holder") {
        // Keep the guest from adopting its membership. Let replication
        // and every account request go through to the non-main holder.
        const prefix = Buffer.from("kuvo installer v1\0");
        const issuer = address(shop);
        const member = pc => {
          const link = readSetup(path.join(pc.home,"run/link.json"));
          return link.shared.membershipAndAccess.value.boxes.some(row => row.key === rental.key) && link;
        };
        let resume;
        const release = relay.intercept(null,issuer,({from,payload}) => {
          if (!resume && payload.includes(prefix)) resume = relay.intercept(issuer,from,packet =>
            packet.payload.includes(prefix) && member(a));
          return false;
        });
        const installing = guest.command(["install","--rental-join"]);
        try {
          await until(() => member(a), "the main admitted the guest", 25000);
          const first = await until(() => member(b), "the holder saw the new member", 25000);
          // Check the very document that introduced this member, even
          // when only a delta from the previous one crossed the relay.
          const signed = JSON.parse(Buffer.from(first.setupReplica.d,"base64url")).body.replica;
          assert.ok(signed.membershipAndAccess.value.boxes.some(row => row.key === rental.key));
          const recovery = signed.ownershipRecovery.value["installer recovery"][rental.key];
          assert.equal(recovery.rental,true);
          assert.deepEqual(first.shared.ownershipRecovery.value["installer recovery"][rental.key],recovery);
          const reads = () => service.requests.filter(({route}) => route === "GET /v1/rentals/"+rental.id).length;
          const initial = reads();
          await until(() => rental.joined || reads() >= initial + 2, "the holder rechecked the guest", 20000);
          assert.equal(rental.joined,false,"the holder did not confirm provisional membership");
        } finally {
          release();
          resume?.();
        }
        await install(home,installing);
        return;
      }
      if (stage === "delayed cancellation") {
        rental.key = Buffer.alloc(32,9).toString("base64url");
        await until(() => rental.bound, "the holder asked the main for the offer", 25000);
        const blocked = [];
        const release = relay.intercept(address(shop), address(home), packet => blocked.push(packet) > 0);
        try {
          rental.checkingJoin = true;
          const setup = () => readSetup(path.join(a.home,"run/link.json"));
          await until(() => Object.values(setup().installerInvites ?? {}).some(row => row.cancelled) && blocked.length,
            "the cancellation reply is still in transit", 20000);
          const me = await home.ask("GET","kuvo/account/me",undefined,desktop,3000);
          assert.equal(me.json.sessionId,"session-2");
          assert.ok(!rental.bound.cancelled);
        } finally {
          release();
          for (const packet of blocked) relay.replay(packet);
        }
        await until(() => rental.bound?.cancelled, "the holder completed the cancellation");
        return;
      }
      await install(home);
      if (stage === "older main") {
        const invites = Object.values(readSetup(path.join(a.home,"run/link.json")).installerInvites);
        const offer = invites.find(invite => invite.claim?.key === rental.key);
        assert.deepEqual(offer?.approved,{key:rental.key});
        assert.equal(offer.credentialSeed,undefined);
      }
      assert.equal(existsSync(signIn),false);
      return;
    }
    if (stage === "open rollback") {
      await shop.run.stop();
      const saved = readFileSync(first);
      shop = await start(a, legacy);
      await handover(shop, home);
      await until(() => !existsSync(signIn), "the session moved on rollback");
      service.pay(hold);
      await shop.run.stop();
      assert.deepEqual(readFileSync(first), saved, "rollback preserved the open purchase");
      await start(a);
      return install(home);
    }
    if (stage === "buyer update") {
      const before = readFileSync(first);
      await handover(shop, home);
      await until(() => !existsSync(signIn), "legacy sign-in transferred");
      await shop.run.stop();
      assert.deepEqual(readFileSync(first), before);
      service.pay(hold);
      // The original buyer comes back two weeks later with the update.
      const saved = JSON.parse(before);
      saved.checkouts[0].at -= 14 * 86400000;
      writeFileSync(first,JSON.stringify(saved));
      await start(a);
      assert.equal(existsSync(signIn), false);
      return install(home);
    }
    if (["admitted guest", "lost offer", "second guest"].includes(stage)) {
      // Home received the purchase. Its receipt and onward delivery are
      // lost, whether the guest failed before joining or after activation.
      const unblock = relay.intercept(address(home),address(shop),() => !!ledger(b) && !!readJSON(ledger(b)).checkouts?.length);
      await handover(shop,home);
      await until(() => !!ledger(b) && readJSON(ledger(b)).checkouts.length, "Home saved the checkout");
      await shop.run.stop();
      unblock();
      service.pay(hold);
      if (stage === "lost offer") {
        rental.key = Buffer.alloc(32, 9).toString("base64url");
        await until(() => rental.bound?.invitation, "the old recipient issued the invitation", 20000);
      } else if (stage === "second guest") {
        await install(home);
        service.ready(rental.key);
      } else {
        rental.delayJoin = true;
        const installed = await guest.command(["install","--rental-join"]);
        assert.equal(installed.code,0,installed.log);
        await until(() => rental.checkingJoin, "the old recipient admitted the guest", 20000);
      }
      const key = (await home.setup()).you.key;
      const release = relay.intercept(address(home),address(c),() => !!readJSON(ledger(b)).sending);
      await handover(home,c);
      await home.run.stop();
      release();
      const removed = await c.ask("DELETE","kuvo/computers/"+key,{wipe:false},desktop,30000);
      assert.ok([200,202].includes(removed.status),removed.text);
      await until(async () => !(await c.setup()).computers.some(row => row.key === key), "retired Home");
      rental.delayJoin = false;
      rental.checkingJoin = stage !== "second guest";
      await start(a);
      if (stage === "second guest") {
        // C never requests the first guest, which is already ready.
        const firstKey = rental.key;
        rental.id += "_2";
        rental.key = rental.bound = rental.activation = undefined;
        rental.joined = false;
        const second = await computer("Second", undefined, () => ({...guestEnv, KUVO_RENTAL_ID:rental.id}), {canonical:true});
        const joining = second.command(["install","--rental-join"]);
        await until(() => rental.joined, "the second guest got the remaining place", 25000);
        assert.equal((await joining).code, 0);
        assert.notEqual(firstKey, rental.key);
        const members = (await c.setup()).computers.map(row => row.key);
        assert.ok(members.includes(firstKey) && members.includes(rental.key));
        assert.equal(rental.claims, 2);
        return;
      }
      if (stage === "lost offer") {
        await until(() => rental.bound?.cancelled, "the third main closed the lost invitation", 25000);
        assert.equal(rental.bound.computerKey, rental.key);
        rental.checkingJoin = false;
        rental.bound = rental.key = undefined;
        return install(c);
      }
      await until(() => rental.joined, "the third main confirmed the same activated guest", 25000);
      assert.equal(rental.claims,1);
      assert.equal((await c.setup()).computers.filter(row => row.key === rental.key).length,1);
      return;
    }
    if (c) {
      let held = false;
      const release = relay.intercept(address(shop), address(home), () => {
        if (readJSON(first).sending) held = true;
        return held;
      });
      await handover(shop, home);
      await until(() => held, "delivery stopped after reserving the destination");
      await shop.run.stop();
      release();
      await handover(home, c);
      if (stage !== "third main") {
        const key = (await home.setup()).you.key;
        await home.run.stop();
        if (stage === "removed destination") {
          const removed = await c.ask("DELETE","kuvo/computers/"+key,{wipe:false},desktop,30000);
          assert.ok([200,202].includes(removed.status),removed.text);
          await until(async () => !(await c.setup()).computers.some(row => row.key === key), "retired the destination");
        } else {
          home = await start(b, legacy);
        }
      }
      service.pay(hold);
      await start(a);
      // A can hear from B before learning about C. The disappearance of
      // A's credential alone doesn't mean C has finished taking over.
      await until(async () => !existsSync(signIn) &&
        (await c.ask("GET","kuvo/account/me",undefined,desktop)).json?.account?.email === "test@example.invalid",
        "the session reached the third main independently", 20000, 250);
      if (stage === "rolled-back destination") {
        assert.ok(readJSON(first).sending, "no decision from an older destination");
        await home.run.stop();
        await start(b);
      }
      return install(c);
    }
    const release = relay.intercept(address(home), address(shop), () => {
      const received = ledger(b);
      return !!received && !!readJSON(received).checkouts?.length;
    });
    await handover(shop, home);
    await until(() => ledger(b) && readJSON(ledger(b)).checkouts.length, "recipient saved the checkout");
    await shop.run.stop();
    release();
    assert.ok(existsSync(signIn), "receipt did not arrive");
    service.pay(hold);
    await install(home);
    await home.run.stop();
    home = await start(b, legacy);
    shop = await start(a);
    await until(() => !existsSync(signIn), "0.8.0 acknowledged the session", 25000);
    assert.equal(readJSON(first).checkouts.length, 0, "a session-only answer reopened a spent place");
    await handover(home, shop);
    await until(() => existsSync(signIn) && !existsSync(accountFile(b)), "session returned");
    assert.equal(readJSON(first).checkouts.length, 0);
    assert.ok(readJSON(first).sending, "the decision still belongs to the recipient");
    // Updating the recipient completes both the outstanding receipt and
    // the return of its invited key, in either order.
    await home.run.stop();
    await start(b);
    await until(() => !readJSON(first).sending && Object.values(readJSON(first).keys).includes(rental.key),
      "settled the original delivery and returned only the guest identity", 25000);
    assert.equal(readJSON(first).checkouts.length, 0);
    assert.equal(rental.claims, 1);
  });

for (const stage of ["checkout", "paid", "claimed", "provisional", "dead provisional", "removed provisional", "activating", "activated", "confirming", "joined", "older holder", "older guest", "older active guest"]) test(
  "a sandbox follows the account when the main changes at " + stage,
  {timeout:120000, skip:stage.startsWith("older ") && !previous}, async t => {
    const { mainEnv, guestEnv, rent, rental, service } = await rentedSandbox(t);
    const { computer, leases, relay } = await bench(t, { handover:true });
    const config = () => mainEnv;
    const a = await computer("Shop", undefined, config);
    const older = stage === "older holder";
    const b = await computer("Home", older ? await previousDebugBox(previous) : undefined, config);
    const guest = await computer("Guest", stage.startsWith("older") && !older ? await previousDebugBox(previous) : undefined, () => guestEnv, { canonical:true });
    const source = a.start();
    let shop = a.connect(await source.ready());
    const setup = async client => (await client("GET", "kuvo/setup")).json;
    const invite = await shop("POST", "kuvo/computers/add/code", {}, desktop);
    const initial = await setup(shop);
    await until(() => leases.leaseFor(initial.setup), "main lease");
    const added = await b.join(invite.json.code);
    assert.equal(added.code, 0, added.log);
    const target = b.start();
    const home = b.connect(await target.ready());
    const handover = async (from, to, box) => {
      const {epoch} = await setup(from);
      const primary = (await setup(to)).you.key;
      await until(() => readSetup(path.join(box.home,"run/link.json")).leadership?.[epoch], "leadership certificate");
      const moved = await from("POST", "kuvo/setup/handover", {primary, epoch}, desktop, 30000);
      assert.equal(moved.status, 202, moved.text);
      for (const client of [from, to]) await until(async () => (await setup(client)).primary?.key === primary, "main changed");
      await until(async () => (await to("GET","kuvo/account/me",undefined,desktop)).json?.account?.email === "test@example.invalid", "account arrived");
    };
    const start = () => guest.command(["install","--rental-join"]);
    const install = async (installer = start()) => {
      await until(() => rental.bound, "the holder invited the paid guest", 23000);
      await until(() => rental.joined, "the holder confirmed the guest", 20000);
      let result;
      installer.then(done => { result = done; });
      await until(() => result, "the guest completed installation", 15000);
      assert.equal(result.code, 0, result.log);
      service.ready(rental.key);
    };
    const hold = await rent(shop, {pay:stage !== "checkout" && !older});
    if (stage === "older active guest") {
      // Earlier images start the resident even if the last activation
      // never reached the main. Only the resident can prove it started.
      const prefix = Buffer.from("kuvo installer v1\0");
      const link = path.join(guest.home,"run/link.json");
      let lost = false;
      const release = relay.intercept(null,address({box:a}),({payload}) => {
        if (payload.includes(prefix) && readSetup(link).installerClaim?.activationPending) {
          lost = true;
          return true;
        }
        return false;
      });
      const installed = await start();
      release();
      assert.equal(installed.code,0,installed.log);
      assert.ok(lost,"lost the final activation request");
      assert.equal(rental.joined,false);
      const invitation = rental.bound.invitation;
      rental.delayJoin = true;
      await guest.start().ready();
      rental.checkingJoin = true;
      rental.delayJoin = false;
      await until(() => rental.joined, "the main recognized its installed guest despite provider failure", 25000);
      assert.equal(rental.bound.invitation,invitation);
      assert.equal(rental.claims,1);
      return;
    }
    // Keep the old offer undelivered until its main is gone for good.
    rental.waiting = stage === "paid";
    const waiting = rental.waiting ? start() : undefined;
    if (waiting) await until(() => rental.bound, "first invitation", 20000);
    if (waiting) rental.missBind = true;
    const failed = stage === "dead provisional" || stage === "removed provisional";
    if (failed || stage === "provisional" || stage === "activated") {
      const issuer = address({box:a});
      const prefix = Buffer.from("kuvo installer v1\0");
      const committed = () => readSetup(path.join(a.home,"run/link.json")).shared.membershipAndAccess.value.boxes.some(peer => peer.key === rental.key);
      let blocked = false;
      let resume;
      const release = relay.intercept(null, issuer, ({from,payload}) => {
        if (!resume && payload.includes(prefix)) resume = relay.intercept(issuer, from, packet => {
          if (packet.payload.includes(prefix) && committed()
              && (failed || stage === "provisional" || readSetup(path.join(guest.home,"run/link.json")).installerClaim?.adopted)) blocked = true;
          return blocked && packet.payload.includes(prefix);
        });
        return false;
      });
      const installer = boxCommand(boxBinary(), guest.home, guest.env, relay, ["install","--rental-join"]);
      installer.child.stdin.end();
      try {
        await until(() => blocked, "membership committed but its reply did not arrive", 20000);
      } finally {
        await installer.stop();
        release();
        resume?.();
      }
    }
    let activationBytes, resumedBytes;
    if (stage === "claimed" || stage === "activating") {
      // Stop after saving the claim, or after adopting the roster but
      // before activation reaches the issuer. Restart in this same home.
      const link = path.join(guest.home, "run/link.json");
      const prefix = Buffer.from("kuvo installer v1\0");
      let paused = false;
      const release = relay.intercept(null, address({box:a}), ({payload}) => {
        if (payload.includes(prefix)) {
          const claim = readSetup(link).installerClaim;
          if (claim && (stage === "claimed" || claim.activationPending)) {
            paused = true;
            if (claim.activationPending) activationBytes = payload.length + 17;
          }
        }
        return paused && payload.includes(prefix);
      });
      const installer = boxCommand(boxBinary(), guest.home, guest.env, relay, ["install","--rental-join"]);
      installer.child.stdin.end();
      try {
        await until(() => paused, "guest claimed its first invitation", 20000);
      } finally {
        await installer.stop();
        release();
      }
      assert.equal(rental.joined, false);
      const { installerClaim } = readSetup(link);
      assert.equal(!!installerClaim.recovery?.secret, false, "no plaintext guest recovery secret");
      assert.equal(typeof installerClaim.sealedRecovery, "string");
      if (stage === "claimed") {
        // An old installer could have archived a cancellation when a
        // previous claim expired. Only this rental's receipt is obsolete.
        const saved = readSetup(link);
        const receipt = { setup:rental.setup, key:rental.key, invite:Buffer.alloc(32,4).toString("base64url"), secret:"fixture" };
        saved.installerCancellations = [receipt, {...receipt, setup:"another-setup"}];
        seedEarlierSetup(link, saved);
      }
    }
    if (stage === "confirming") {
      // The machine has joined, but the broker saw a failure before
      // receiving /joined. Leave that decision to the new holder.
      rental.delayJoin = true;
      const installed = await start();
      assert.equal(installed.code, 0, installed.log);
      await until(() => rental.checkingJoin, "failure during the first confirmation", 20000);
    }
    const failedKey = rental.key;
    if (stage === "removed provisional") {
      const removed = await shop("DELETE","kuvo/computers/"+failedKey,{wipe:false},desktop,30000);
      assert.ok([200,202].includes(removed.status),removed.text);
      await until(async () => !(await setup(shop)).computers.some(row => row.key === failedKey), "removed before activation");
    }
    const firstOffer = rental.bound?.invitation;
    if (stage === "activated") {
      await until(() => rental.joined, "the guest adopted membership and activation reached the main", 15000);
      const { activation } = rental;
      assert.equal(Buffer.byteLength(activation), 234);
      assert.equal(Buffer.byteLength(JSON.stringify({activation})) - 1, 258, "activation field plus comma");
      rental.waiting = true;
    }
    if (stage === "joined") await install();
    await handover(shop, home, b);
    const file = ledger(a);
    await until(() => !existsSync(accountFile(a)), "the former holder received the acknowledgement");
    assert.equal(readJSON(file).checkouts.length, older ? 1 : 0);
    assert.equal(readJSON(file).sending, undefined);
    await source.stop();
    if (older) {
      // An older recipient acknowledged only the sign-in. Its return
      // transfer must leave the original holder's checkout usable.
      assert.equal((await home("GET","kuvo/account/me",undefined,desktop)).json.account.email, "test@example.invalid");
      service.pay(hold);
      shop = a.connect(await a.start().ready());
      await handover(home, shop, a);
      await target.stop();
    }
    if (failed) {
      rental.checkingJoin = true;
      await until(() => rental.bound?.cancelled, "the setup released an unactivated guest", 20000);
      assert.equal(rental.bound.computerKey,failedKey);
      assert.equal(rental.joined,false);
      assert.ok(!(await setup(home)).computers.some(row => row.key === failedKey));
      rental.checkingJoin = false;
      rental.bound = rental.key = undefined;
      const replacement = await computer("Replacement", undefined, () => guestEnv, {canonical:true});
      await install(replacement.command(["install","--rental-join"]));
      assert.notEqual(rental.key,failedKey);
      assert.equal(rental.claims,2);
      assert.equal((await setup(home)).computers.filter(row => row.key === rental.key).length,1);
      return;
    }
    if (stage === "checkout") service.pay(hold);
    if (stage === "provisional" || stage === "activating") {
      await until(() => rental.joined || rental.bound?.invitation !== firstOffer, "the new main resumed provisional membership", 20000);
      assert.equal(rental.joined, false, "provisional membership cannot make the sandbox ready");
      // The broker can claim activation both before and after the guest
      // adopts membership. Neither lets it skip the main's activation.
      rental.reportConfirmed = true;
      if (stage === "activating") {
        const prefix = Buffer.from("kuvo installer v1\0");
        t.after(relay.intercept(null, address({box:b}), ({payload}) => {
          if (payload.includes(prefix)) resumedBytes ??= payload.length + 17;
          return false;
        }));
      }
    }
    if (waiting || stage === "claimed") {
      await until(() => rental.bound?.invitation !== firstOffer, "the new main issued a usable offer", 20000);
      rental.waiting = false;
    }
    if (stage === "confirming") {
      rental.delayJoin = false;
      await until(() => rental.joined, "the new holder confirmed the original guest", 20000);
      assert.equal(rental.bound.invitation, firstOffer, "no cancellation or second offer");
      service.ready(rental.key);
    } else if (stage !== "joined") await install(waiting);
    if (stage === "activating") {
      t.diagnostic(`Encrypted activation with relay header ${activationBytes} bytes, resumed ${resumedBytes} bytes`);
      assert.equal(activationBytes,427);
      assert.equal(resumedBytes, activationBytes + 67);
    }
    if (["claimed", "provisional", "activating", "activated"].includes(stage)) {
      const { installerClaim, installerCancellations } = readSetup(path.join(guest.home,"run/link.json"));
      assert.equal(!!installerClaim?.sealedRecovery || !!installerClaim?.recovery,false,"retired the guest recovery secret");
      assert.deepEqual((installerCancellations ?? []).map(row => row.setup), stage === "claimed" ? ["another-setup"] : [],
        "no archived rental secret on reissue");
    }
    const members = async client => (await setup(client)).computers.filter(row => row.key === rental.key);
    assert.equal((await members(older ? shop : home)).length, 1);
    if (stage === "paid") {
      shop = a.connect(await a.start().ready());
      await handover(home, shop, a);
      await target.stop();
    }
    const holder = stage === "paid" || older ? shop : home;
    assert.equal((await members(holder)).length, 1);
    assert.equal(rental.claims, 1);
    service.endRental();
    rental.revoked = true;
    assert.equal((await holder("GET","kuvo/account/subscriptions",undefined,desktop)).status, 200);
    await until(async () => !(await members(holder)).length, "the current holder retired the erased guest", 20000);
    assert.equal(service.requests.filter(r => r.route === "POST /v1/holds").length, 1);
  });

test("an expired place stays spent after the guest joined and left while its holder was away", {timeout:90000}, async t => {
  const { computer } = await bench(t);
  const { mainEnv, guestEnv, rent, rental, service } = await rentedSandbox(t);
  const holder = await computer("Studio", undefined, () => mainEnv);
  const guest = await computer("Rental", undefined, () => guestEnv, { canonical:true });
  const run = holder.start();
  const ask = holder.connect(await run.ready());
  await rent(ask);
  rental.waiting = rental.delayJoin = true;
  const installer = guest.command(["install","--rental-join"]);
  await until(() => rental.bound, "guest invited", 20000);
  const file = ledger(holder);
  // The holder's last view when it went offline. Keep the real setup
  // and let it admit and retire the guest in the intervening time.
  const away = readJSON(file);
  rental.waiting = false;
  const joined = await installer;
  assert.equal(joined.code,0,joined.log);
  const old = rental.key;
  const removed = await ask("DELETE","kuvo/computers/"+old,{wipe:false},desktop,30000);
  assert.ok([200,202].includes(removed.status),removed.text);
  await until(async () => !(await ask("GET","kuvo/setup")).json.computers.some(row => row.key === old), "guest retired");
  await run.stop();
  away.checkouts[0].places[0].until = Date.now() - 1;
  writeFileSync(file,JSON.stringify(away));
  rental.key = Buffer.alloc(32,9).toString("base64url");
  rental.bound = undefined;
  rental.checkingJoin = false;
  const reads = () => service.requests.filter(r => r.route === "GET /v1/rentals/sbx_fixture").length;
  const before = reads();
  await holder.start().ready();
  await until(() => reads() >= before + 2, "holder checked the attempted substitution twice", 25000);
  assert.equal(!!rental.bound,false,"a retired key spent this place");
});

test("a replacement gets the held place after the first invitation expires", { timeout:60000 }, async t => {
  const sandbox = await rentedSandbox(t);
  const { computer } = await bench(t);
  const box = await computer("Studio", undefined, () => ({...sandbox.mainEnv, KUVO_TEST_INVITATIONS:"0"}));
  const guest = await computer("Replacement", undefined, () => sandbox.guestEnv, {canonical:true});
  const main = box.connect(await box.start().ready());
  await sandbox.rent(main);
  sandbox.rental.key = Buffer.alloc(32, 9).toString("base64url");
  await until(() => sandbox.rental.bound, "first offer", 18000);
  sandbox.rental.bound = undefined;
  const joining = guest.command(["install","--rental-join"]);
  await until(() => sandbox.rental.claims, "replacement claim");
  const requests = sandbox.service.requests;
  const after = requests.length;
  await until(() => requests.slice(after).some(r => r.route === "GET /v1/rentals/sbx_fixture"), "retry while occupied");
  assert.equal(sandbox.rental.bound, undefined);
  const file = ledger(box);
  const places = JSON.parse(readFileSync(file,"utf8"));
  places.checkouts[0].places[0].until = Date.now()-1;
  writeFileSync(file, JSON.stringify(places));
  const joined = await joining;
  assert.equal(joined.code, 0, joined.log);
  await until(() => sandbox.rental.joined, "replacement joined");
});

test("reconnecting to the same holder after a failed lookup resumes following", {timeout:50000}, async t => {
  const { main, member, service, mark, buy } = await setup(t);
  const sub = await buy();
  mark();
  service.holderUnavailable(true);
  await main.run.stop();
  await until(() => service.requests.some(r => r.route === "POST /v1/signin/holder"), "failed lookup during disconnect");
  await main.restart();
  await until(async () => (await member.rows()).some(r => r.key === main.key && r.reach === "connected"), "same holder returned");
  await main.call("POST", "subscriptions/" + sub + "/cancel", {});
  await until(async () => (await member.sandbox())?.status === "scheduled_cancel", "member followed the changed digest", 16000);
});

test("a valid session and unavailable list preserve paid rows over restart", async t => {
  const { main, service, buy, mark } = await setup(t);
  await buy();
  await main.run.stop();
  service.unavailable(true);
  mark();
  await main.restart();
  await until(() => service.requests.some(r => r.route === "GET /v1/subscriptions"), "first list failed");
  await main.call("GET", "me");
  const dir = path.join(main.box.home, "run/account");
  const file = path.join(dir, readdirSync(dir).find(name => name.endsWith(".rentals.json")));
  const saved = JSON.parse(readFileSync(file, "utf8"));
  assert.equal(saved.rows?.[0]?.id, "sbx_asleep");
  assert.equal((await main.sandbox())?.state, "ready");
});

test("retired holders cannot answer from old sessions or deliver late plans", {timeout:130000}, async t => {
  const { main, member, third, service, buy, mark, relay, sent } = await setup(t, {speed:1});
  await buy();
  await member.run.stop();
  mark();
  service.retire();
  // Exceed one minute of cached authority but stay inside the five-minute session check.
  await delay(61000);
  assert.ok(!service.requests.some(r => r.route === "GET /v1/me"));
  await member.restart();
  await until(() => service.requests.some(r => r.route === "GET /v1/me"), "holder revalidated before answering", 15000);
  for (const box of [main, member]) await until(async () => !await box.sandbox(), "no retired rows");

  // Now hold an answer that really was valid when sent. Release it only
  // after the reader has confirmed a replacement sign-in on another member.
  const signIn = async box => {
    const { challengeId } = await box.call("POST", "signin/start", {email:"test@example.invalid"}, 202);
    return box.call("POST", "signin/verify", {challengeId, code:"ABCD1234"});
  };
  await signIn(main);
  await until(async () => (await third.sandbox())?.state === "ready", "fresh session reached the reader");
  const held = [];
  mark();
  const release = relay.intercept(address(main), address(third), packet => held.push(packet) > 0);
  const late = third.ask("GET", "kuvo/account/subscriptions", undefined, desktop);
  await until(() => sent("accountAnswer") && held.length, "first holder answered");
  assert.equal((await signIn(member)).sessionId, "session-2");
  assert.equal((await third.call("GET", "me")).sessionId, "session-2");
  release();
  for (const packet of held) relay.replay(packet);
  assert.equal((await late).status, 503);
});

test("a late signed-out answer cannot erase the replacement holder's rows", async t => {
  const { main, member, third, service, buy, relay, mark, sent } = await setup(t, {speed:1});
  await buy();
  const { challengeId } = await member.call("POST", "signin/start", {email:"test@example.invalid"}, 202);
  // Desk asks the original holder. Deliver that request only after recovery
  // has retired its credential and Desk has received the new holder's rows.
  const held = [];
  mark();
  const release = relay.intercept(address(third), address(main), packet => held.push(packet) > 0);
  const late = third.ask("GET", "kuvo/account/me", undefined, desktop);
  await until(() => sent("accountCall") && held.length, "Desk asked the old holder");
  service.renewalFailed();
  assert.equal((await member.call("POST", "signin/verify", {challengeId, code:"ABCD1234"})).sessionId, "session-2");
  await until(async () => (await third.sandbox())?.status === "past_due", "Desk received the replacement's plans");
  mark();
  release();
  for (const packet of held) relay.replay(packet);
  const response = await late;
  assert.ok(service.requests.some(r => r.route === "GET /v1/me"), "the old credential was refused");
  assert.equal((await third.sandbox())?.status, "past_due");
  assert.equal(response.status, 503);
});

test("a failed list after a changed revision leaves the next request due", {timeout:60000}, async t => {
  const { main, member, service, buy, mark, sent } = await setup(t, {speed:15});
  await buy();
  await member.run.stop();
  mark();
  service.renewalFailed();
  service.unavailable(true);
  const lists = () => service.requests.filter(r => r.route === "GET /v1/subscriptions").length;
  await until(() => lists() === 1, "the resting check found a changed revision but could not read the list", 26000);
  assert.equal((await main.sandbox()).state, "ready");
  service.unavailable(false);
  mark();
  await member.restart();
  await until(() => sent("accountAnswer"), "the returning member received an answer");
  assert.equal(lists(), 1, "verify the changed list again before serving the saved rows");
  await until(async () => (await member.sandbox())?.status === "past_due", "the first answer contained the new plans");
});

test("opening Plans sees fresh room and prices once even at the same revision", {timeout:40000}, async t => {
  const { member, third, service, buy, mark } = await setup(t, {speed:120});
  await buy();
  const page = async () => {
    await member.call("GET", "me");
    await member.call("GET", "availability");
    return (await member.call("GET", "subscriptions")).subscriptions[0];
  };
  service.offer(4900, "sold_out");
  assert.equal((await page()).changes?.max, "sold_out");
  service.offer(5100, "room");
  mark();
  assert.equal((await page()).changes.max, "room");
  const reads = name => service.requests.filter(r => r.route === "GET /v1/" + name).length;
  assert.deepEqual([reads("subscriptions"), reads("availability")], [1, 1]);
  assert.match((await member.sandbox()).planLine.title, /\$51/);
  // The other computer reads its prices on demand after ten simulated minutes.
  await until(async () => (await third.sandbox())?.planLine?.title.includes("$51"), "Computers refreshed prices", 12000);
  assert.equal(reads("availability"), 2);
});

test("waiting for the provider after export uses the resting session interval", {timeout:50000}, async t => {
  const { service, main, buy, mark } = await setup(t, {speed:15});
  await buy();
  service.endRental({exportUntil:new Date(Date.now()-1000).toISOString(), savingFiles:false});
  await main.call("GET","subscriptions");
  await until(() => service.requests.some(r => r.route === "GET /v1/rentals/sbx_asleep"), "removal is unconfirmed");
  mark();
  // Two fast ticks fit before the first resting check at twenty seconds.
  await delay(11000);
  assert.equal(service.requests.filter(r => r.route === "GET /v1/me").length, 0);
  await until(() => service.requests.some(r => r.route === "GET /v1/me"), "ordinary session check", 14000);
});
