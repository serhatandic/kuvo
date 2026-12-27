// Installer codes run through two real residents and a private relay. The same
// scenario can pair two different box binaries during the switch-over.
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, boxCommand, isolatedEnv, launch, privateHome, readJSON, scratch, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { nativeSignIns } from "./engine.mjs";
import { macHelper } from "./stand-ins/mac-helper-stand-in.mjs";
import { openCodeSignIns, refuseSignIns, signedInBefore, withOpenCode, withoutOpenCode } from "./stand-ins/opencode-sign-ins.mjs";
import { settingsOf } from "./settings-store.mjs";

test("a short setup code joins only the computer approved in the app", { timeout: 90000 }, async t => {
  const { createServer } = await import("node:http");
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  let offset = 0;
  let offline = false;
  const codes = new SetupCodes(() => Date.now() + offset);
  const server = createServer((request, response) => offline ? response.writeHead(503).end() : codes.handle(request, response, "127.0.0.1"));
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const configure = () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) });
  const { computer, leases } = await bench(t);
  const main = await computer("Studio", undefined, configure);
  const applicant = await computer("Workshop", undefined, configure);
  const other = await computer("Spare", undefined, configure);
  const ask = main.connect(await main.start().ready());
  const setup = async () => (await ask("GET", "kuvo/setup")).json;
  const original = await setup();
  const post = (route, body) => ask("POST", "kuvo/computers/add/" + route, body, {"x-kuvo-from": "app"});
  const issue = async (body = {short:true}) => {
    const reply = await post("code", body);
    assert.equal(reply.status, 201, reply.text);
    assert.match(reply.json.code, /^[2-9A-HJKMNP-Z]{4}(-[2-9A-HJKMNP-Z]{4}){2}$/);
    assert.ok(reply.json.ticket);
    return reply.json;
  };
  offline = true;
  const unavailable = await post("code", {short:true});
  assert.equal(unavailable.status, 503, "asked again by itself once it's back");
  assert.equal(unavailable.json.code, undefined);
  offline = false;
  const expired = await issue({});
  await until(() => leases.leaseFor(original.setup), "The main computer needs a lease.");
  const refused = await post("pairing", {ticket:expired.ticket, action:"long"});
  assert.equal(refused.status, 409);
  assert.equal(refused.json.code, undefined);
  assert.match((await other.join("kuvo-add-1.e30")).log, /not a setup code/);
  offset = 900001;
  assert.match((await other.join(expired.code)).log, /expired/);
  offset = 0;
  for (const action of ["deny", "approve"]) {
    const {code,ticket} = await issue();
    const typo = (code.startsWith("A") ? "B" : "A") + code.slice(1);
    assert.match((await other.join(typo)).log, /not a setup code/);
    const pair = (action, request) => post("pairing", {ticket, action, request});
    const outcome = await applicant.join(code.toLowerCase(), { afterStart: async child => {
      await until(() => child.log().includes("Allow it there"), () => child.log());
      const poll = await pair("poll");
      assert.equal(poll.json.state, "request", poll.text);
      const {request, number, name, system, source} = poll.json;
      assert.ok(name && system && child.log().includes(number));
      assert.equal(source, "127.0.0.1");
      assert.equal((await pair("approve", "stale")).status, 409);
      assert.match((await other.join(code)).log, /already used/);
      assert.equal((await setup()).computers.length, 1);
      const decided = await pair(action, request);
      assert.equal(decided.status, 200, decided.text);
      assert.equal(decided.json.state, action === "approve" ? "approved" : "denied");
      assert.equal((await pair("approve", request)).status, 409);
      if (action === "approve") {
        const joined = await until(async () => (await setup()).computers.find(row => row.name === "Workshop"), () => child.log());
        assert.equal(joined.key, decided.json.key);
      }
    }});
    if (action === "deny") {
      assert.notEqual(outcome.code, 0);
      assert.match(outcome.log, /denied/);
      assert.equal((await setup()).computers.length, 1);
    } else {
      assert.equal(outcome.code, 0, outcome.log);
      assert.equal((await setup()).computers.length, 2);
      assert.match((await other.join(code)).log, /already used/);
      assert.match((await other.join(code)).log, /Too many tries/);
      assert.equal((await setup()).computers.length, 2);
    }
  }
});

test("a desktop joins through approval without replacing another setup", { timeout: 90000 }, async t => {
  const { createServer } = await import("node:http");
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  let offset = 0, offline = false;
  const codes = new SetupCodes(() => Date.now() + offset);
  let requests = 0;
  const server = createServer((request, response) => {
    requests++;
    if (offline) return response.writeHead(503).end();
    return codes.handle(request, response, "127.0.0.1");
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const configure = () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) });
  const { computer, leases } = await bench(t);
  const homes = {}, residents = {};
  const desktop = async name => {
    const box = await computer(name, undefined, configure);
    homes[name] = box.home;
    const resident = box.start();
    residents[name] = { box, resident };
    return box.connect(await resident.ready());
  };
  const main = await desktop("Studio");
  let app = await desktop("Workshop");
  const setup = async ask => (await ask("GET", "kuvo/setup")).json;
  const original = await setup(main), before = await setup(app);
  const route = "kuvo/computers/join";
  const post = async (ask, path, body) => {
    const result = await ask("POST", path, body, { "x-kuvo-from": "app" });
    assert.ok([200, 201].includes(result.status), result.text);
    return result.json;
  };
  const join = (action = "status", code, ask = app) => post(ask, route, {action, code});
  const waitFor = async state => {
    let last;
    return until(async () => (last = await join()).state === state && last, () => JSON.stringify({state, last}));
  };
  const issue = () => post(main, "kuvo/computers/add/code", {short: true});
  const info = await app("GET", "kuvo/info");
  assert.equal(info.status, 200, info.text);
  assert.ok(info.json.features.includes("computers.join"), "The joining computer advertises desktop enrollment");
  const ready = await join();
  assert.equal(ready.state, "ready", ready.message);
  const link = path.join(homes.Workshop, "run", "link.json");
  const standalone = readSetup(link);
  const kept = path.join(homes.Workshop, "attachments", "local.txt");
  write(kept, "already here");
  assert.equal((await app("POST", route, {action: "status"})).status, 403);
  assert.equal((await join("request", "K7QF-2MXD-AB2H")).state, "invalid");
  assert.equal(requests, 0);
  const expired = await issue();
  await until(() => leases.leaseFor(original.setup), "Waiting for Studio’s lease");
  offset = 900001;
  await join("request", expired.code);
  await waitFor("expired");
  offset = 0;
  for (const action of ["deny", "approve"]) {
    const {code, ticket} = await issue();
    await join("request", code.replaceAll("-", "").toLowerCase());
    const waiting = await waitFor("waiting");
    const pair = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket, action, request});
    const pending = await pair("poll");
    assert.equal(pending.name, "Workshop");
    assert.ok(pending.system && pending.source);
    assert.match(waiting.number, /^\d{3} \d{3}$/);
    assert.equal(pending.number, waiting.number);
    assert.equal((await setup(main)).computers.length, 1);
    assert.equal((await setup(app)).setup, before.setup);
    assert.deepEqual(await join("request", code), waiting);
    assert.deepEqual(await join("reset"), waiting);
    if (action === "deny") {
      offline = true;
      await waitFor("offline");
      offline = false;
    }
    const result = await pair(action, pending.request);
    if (action === "deny") {
      await waitFor("denied");
      assert.equal((await setup(app)).setup, before.setup);
      await join("request", code);
      await waitFor("expired");
    } else {
      const joined = await waitFor("joined");
      assert.equal(joined.primary, "Studio");
      assert.equal(result.key, before.you.key);
      assert.equal((await setup(app)).setup, original.setup);
      assert.equal((await setup(app)).you.key, before.you.key);
      assert.equal((await setup(main)).computers.length, 2);
      assert.equal((await join("request", code)).state, "blocked");
      assert.equal((await join("status", undefined, main)).state, "blocked");
      assert.equal((await setup(app)).setup, original.setup);
    }
    assert.equal(fs.readFileSync(kept, "utf8"), "already here");
  }

  const key = before.you.key;
  const removed = await main("POST", `kuvo/computers/${key}/unlink`,
    { operation: Buffer.alloc(16, 43).toString("base64url") }, { "x-kuvo-from": "app" });
  assert.equal(removed.status, 200, removed.text);
  await until(() => {
    const state = readSetup(link);
    return state.departedKey === key && state.setup?.role === "primary" && !state.localUnlink;
  }, "Workshop did not finish unlinking", 30000);
  const next = await issue();
  const count = requests;
  const again = await join("status");
  assert.equal(again.state, "ready", JSON.stringify(again));
  const retired = readSetup(link);
  assert.equal((await join("request", "K7QF-2MXD-AB2H")).state, "invalid");
  assert.equal((await setup(app)).you.key, key);

  // An unsent bot change still needs the old secret to verify its seal.
  const held = path.join(homes.Workshop, "run", "bots-held", "bot_far1.json");
  write(held, "unreadable");
  try {
    await join("request", next.code);
    await waitFor("blocked");
    assert.equal((await setup(app)).you.key, key);
    assert.equal(requests, count);
  } finally {
    fs.unlinkSync(held);
  }

  // Fail the new signer's checkpoint write after generating the replacement keys.
  const checkpoints = path.join(homes.Workshop, "run", "setup-checkpoints");
  fs.renameSync(checkpoints, checkpoints + ".saved");
  try {
    write(checkpoints, "unavailable");
    await join("request", next.code);
    await waitFor("blocked");
    assert.equal((await setup(app)).you.key, key);
    const unchanged = readSetup(link);
    for (const field of ["key", "sign", "secret", "setup", "keyNow"]) {
      assert.deepEqual(unchanged[field], retired[field], field);
    }
    assert.equal(requests, count, "The new code must still be available");
  } finally {
    fs.unlinkSync(checkpoints);
    fs.renameSync(checkpoints + ".saved", checkpoints);
  }
  const { box, resident } = residents.Workshop;
  await resident.stop();
  const recovered = box.start();
  app = box.connect(await recovered.ready());
  assert.equal((await setup(app)).you.key, key);
  await join("request", next.code);
  const comparing = await waitFor("waiting");
  const renewed = readSetup(link);
  for (const field of ["key", "sign", "secret", "keyNow"]) {
    assert.notEqual(renewed[field], retired[field], field);
  }
  assert.equal((await setup(main)).computers.length, 1);
  const rejoin = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: next.ticket, action, request});
  const applicant = await rejoin("poll");
  assert.equal(applicant.number, comparing.number);
  await rejoin("deny", applicant.request);
  await waitFor("denied");
  assert.equal((await setup(main)).computers.length, 1);
  const returning = await issue();
  await join("request", returning.code);
  await waitFor("waiting");
  const allow = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: returning.ticket, action, request});
  const approval = await allow("poll");
  const approved = await allow("approve", approval.request);
  assert.equal(approved.key, renewed.keyNow);
  assert.equal((await waitFor("joined")).primary, "Studio");
  assert.equal((await setup(app)).setup, original.setup);
  assert.equal((await setup(app)).you.key, renewed.keyNow);
  // The main uses this origin to restore Work Queue links to local sessions.
  const members = readSetup(path.join(homes.Studio, "run", "link.json")).shared.membershipAndAccess.value;
  const returned = members.boxes.find(peer => peer.key === renewed.keyNow);
  assert.equal(returned.joinedWork.previous, key);
  assert.equal(returned.joinedWork.setup, retired.setup.id);
  assert.equal(fs.readFileSync(kept, "utf8"), "already here");
  // The resident, not just the temporary enrollment connection, must
  // receive authenticated mail on the new address without a restart.
  const secondRemoval = await main("POST", `kuvo/computers/${renewed.keyNow}/unlink`,
    { operation: Buffer.alloc(16, 44).toString("base64url") }, { "x-kuvo-from": "app" });
  assert.equal(secondRemoval.status, 200, secondRemoval.text);
  await until(() => {
    const state = readSetup(link);
    return state.departedKey === renewed.keyNow && state.setup?.role === "primary" && !state.localUnlink;
  }, "Workshop did not receive mail on its new identity", 30000);
  await recovered.stop();

  // A restored standalone copy predating removal cannot know its key was
  // retired. The main rejects that key after the local reservation.
  const restored = await issue();
  seedEarlierSetup(link, standalone);
  app = box.connect(await box.start().ready());
  await join("request", restored.code);
  await waitFor("waiting");
  const pair = (action, request) => post(main, "kuvo/computers/add/pairing", {ticket: restored.ticket, action, request});
  const pending = await pair("poll");
  await pair("approve", pending.request);
  const rejection = await waitFor("blocked");
  assert.match(rejection.message, /new identity/);
  const after = readSetup(link);
  assert.equal(after.setup.id, standalone.setup.id);
  assert.ok(!after.installerClaim && !after.joinWork, "An unsuccessful enrollment must release the reservation");
  assert.equal((await join("reset")).state, "ready");
  const other = await desktop("Spare");
  const target = await setup(other);
  const retry = await post(other, "kuvo/computers/add/code", {short: true});
  await until(() => leases.leaseFor(target.setup), "Waiting for Spare’s lease");
  await join("request", retry.code);
  await waitFor("waiting");
  const decide = (action, request) => post(other, "kuvo/computers/add/pairing", {ticket: retry.ticket, action, request});
  const second = await decide("poll");
  await decide("approve", second.request);
  assert.equal((await waitFor("joined")).primary, "Spare");
  assert.equal((await setup(app)).setup, target.setup);
  assert.equal(fs.readFileSync(kept, "utf8"), "already here");
});

test("an installer code binds one computer, survives a retry, and keeps its identity", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const memberImplementation = process.env.KUVO_CONFORMANCE_JOIN_BIN
    ? boxBinary(process.env.KUVO_CONFORMANCE_JOIN_BIN) : boxBinary();
  const newComputer = await computer("Workshop", memberImplementation);
  const stranger = await computer("Spare", memberImplementation);
  const ask = main.connect(await main.start().ready());
  const original = await ask("GET", "kuvo/setup");
  assert.equal(original.status, 200, original.text);

  const denied = await ask("POST", "kuvo/computers/add/code", { credentials: "all" }, { "x-kuvo-from": "mac" });
  assert.equal(denied.status, 400, denied.text);
  assert.deepEqual(denied.json, { message: "Choose sign-ins and keys by their checklist IDs." });

  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(original.json.setup), "The main computer did not claim a relay lease.");
  const { code, expires } = invite.json;
  const format = "kuvo-add-1.";
  assert.ok(code.startsWith(format));
  const { token, ...scope } = JSON.parse(Buffer.from(code.slice(format.length), "base64url"));
  assert.equal(scope.expires, expires);
  assert.equal(scope.setup, original.json.setup);
  assert.equal(scope.primary, original.json.you.key);
  const id = createHash("sha256").update(token).digest("base64url");
  const mainLink = () => readSetup(path.join(main.home, "run", "link.json"));
  assert.deepEqual(mainLink().installerInvites[id], { setup: scope.setup, epoch: 1, expires });
  assert.equal(JSON.stringify(mainLink()).includes(token), false);

  const applicant = () => readSetup(path.join(newComputer.home, "run", "link.json"));
  // Drop only the installer reply after the signed roster has been saved. The
  // applicant never sees the result and is stopped while its claim is on disk.
  const prefix = Buffer.from("kuvo installer v1\0");
  const mainAddress = Buffer.from(scope.address, "base64url");
  const committed = () => mainLink().shared.membershipAndAccess.value.boxes.length === 2;
  let releaseResponse;
  const stopWatching = relay.intercept(null, mainAddress, ({ from, payload }) => {
    if (!releaseResponse && payload.includes(prefix)) {
      releaseResponse = relay.intercept(mainAddress, from, ({ payload }) => committed() && payload.includes(prefix));
    }
    return false;
  });
  let reserved;
  try {
    const interrupted = await newComputer.join(code, { afterStart: async child => {
      await until(committed, "The main computer did not save membership before sending the answer.");
      reserved = applicant();
      assert.equal(reserved.installerClaim.invite, id);
      assert.notEqual(reserved.installerClaim.adopted, true);
      await child.stop();
    }});
    assert.notEqual(interrupted.code, 0);
  } finally {
    stopWatching();
    releaseResponse?.();
  }
  const joined = await newComputer.join(code);
  assert.equal(joined.code, 0, joined.log);
  const first = applicant();
  assert.equal(first.key, reserved.key);
  assert.equal(first.sign, reserved.sign);
  assert.equal(first.secret, reserved.secret);
  assert.equal(first.installerClaim.invite, id);
  assert.equal(first.installerClaim.adopted, true);
  assert.equal(first.installerClaim.activationPending, undefined);
  assert.equal(mainLink().installerInvites[id].activated, true);
  const retry = await newComputer.join(code);
  assert.equal(retry.code, 0, retry.log);
  const replayed = applicant();
  assert.equal(replayed.key, first.key);
  assert.equal(replayed.sign, first.sign);
  assert.equal(replayed.secret, first.secret);

  const secondUse = await stranger.join(code);
  assert.notEqual(secondUse.code, 0);
  assert.match(secondUse.log, /This installer code is no longer available/);
  const member = newComputer.connect(await newComputer.start().ready());
  const theirs = await member("GET", "kuvo/setup");
  assert.equal(theirs.status, 200, theirs.text);
  assert.equal(theirs.json.you.role, "member");
  assert.equal(theirs.json.setup, scope.setup);
  const primaryView = await ask("GET", "kuvo/setup");
  const roster = setup => setup.computers.map(({ key, name, role }) => ({ key, name, role }));
  assert.deepEqual(roster(primaryView.json), [
    { key: scope.primary, name: "Studio", role: "primary" },
    { key: theirs.json.you.key, name: "Workshop", role: "member" },
  ]);
  assert.deepEqual(roster(theirs.json), roster(primaryView.json));
});

// Starting a resident reports its own settings even if nobody did any work.
async function startIndependently(applicant) {
  const independent = applicant.start();
  const ready = applicant.connect(await independent.ready());
  const own = await ready("GET", "kuvo/setup");
  assert.equal(own.json.you.role, "primary", own.text);
  const key = own.json.you.key;
  await until(() => readSetup(path.join(applicant.home, "run", "link.json"))
    .shared?.setupChoices?.value?.["otherComputers:" + key],
    "The independent computer never reported its own settings.");
  await independent.stop();
  return key;
}

test("an expired installer code is refused and leaves the computer out, and a fresh one joins", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const applicant = await computer("Workshop");
  const ask = main.connect(await main.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const expired = JSON.parse(Buffer.from(invite.json.code.slice("kuvo-add-1.".length), "base64url"));
  expired.expires = Date.now() - 1;
  const code = "kuvo-add-1." + Buffer.from(JSON.stringify(expired)).toString("base64url");
  const standalone = await startIndependently(applicant);
  const before = readSetup(path.join(applicant.home, "run", "link.json"));
  const refused = await applicant.join(code);
  assert.equal(refused.code, 1, refused.log);
  assert.match(refused.log, /This installer code has expired/);
  assert.deepEqual(readSetup(path.join(applicant.home, "run", "link.json")), before);
  assert.equal((await ask("GET", "kuvo/setup")).json.computers.length, 1);
  const fresh = await applicant.join(invite.json.code);
  assert.equal(fresh.code, 0, fresh.log);
  const joined = (await ask("GET", "kuvo/setup")).json.computers.find(row => row.name === "Workshop");
  assert.ok(joined);
  assert.notEqual(joined.key, standalone, "a fresh installer code still rotates the standalone keys");
});

test("the main refuses a code whose stored invitation has expired even when the code still says it is valid", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const applicant = await computer("Workshop");
  const running = main.start();
  const ask = main.connect(await running.ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const { token, expires } = JSON.parse(Buffer.from(invite.json.code.slice("kuvo-add-1.".length), "base64url"));
  assert.ok(expires > Date.now(), "the applicant’s code still says it is valid");
  // Expire only the main computer's stored invitation; the code the applicant presents still
  // carries its future `expires`.
  await running.stop();
  const mainLink = path.join(main.home, "run", "link.json");
  const link = readSetup(mainLink);
  const id = createHash("sha256").update(token).digest("base64url");
  assert.ok(link.installerInvites[id], "the main stored the invitation by its token’s hash");
  link.installerInvites[id].expires = Date.now() - 1;
  seedEarlierSetup(mainLink, link);
  const restarted = main.start();
  const askAgain = main.connect(await restarted.ready());
  const refused = await applicant.join(invite.json.code);
  assert.equal(refused.code, 1, refused.log);
  assert.match(refused.log, /This installer code is no longer available/);
  assert.equal(readSetup(path.join(applicant.home, "run", "link.json")).setup, undefined);
  assert.equal((await askAgain("GET", "kuvo/setup")).json.computers.length, 1);
});

test("an invitation pasted as a setup code leaves the new computer’s home untouched", async t => {
  const implementation = boxBinary();
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  privateHome(home);
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  for (const version of [0, 1, 2]) {
    const args = ["install", "--join"];
    const process = boxCommand(implementation, home, isolatedEnv(root), { url: "ws://127.0.0.1:1" }, args);
    t.after(() => process.stop());
    process.child.stdin.end(`kuvo-add-${version}.e30\n`);
    assert.equal((await process.exited).code, 1);
    assert.match(process.log(), /not a setup code/);
    assert.deepEqual(fs.readdirSync(home), []);
    const fresh = path.join(root, `fresh-${version}`);
    const going = launch(implementation.file, args, { ...isolatedEnv(root), KUVO_HOME: fresh }, root);
    t.after(() => going.stop());
    going.child.stdin.end(`kuvo-add-${version}.e30\n`);
    assert.equal((await going.exited).code, 1);
    assert.match(going.log(), /not a setup code/);
    assert.equal(fs.existsSync(fresh), false, "a rejected code does not make an installation directory");
  }
});

test("ordinary installer enrollment keeps a used independent computer’s work", { timeout: 45_000 }, async t => {
  const { computer, leases } = await bench(t);
  const issuer = await computer("Studio");
  const independent = await computer("Independent", undefined, undefined, { canonical: true });
  const resident = independent.start();
  const own = await independent.connect(await resident.ready())("GET", "kuvo/setup");
  assert.equal(own.status, 200, own.text);
  assert.equal(own.json.you.role, "primary");
  await resident.stop();
  const session = '{"id":"ses_here"}\n';
  const work = path.join(independent.home, "agents", "sessions", "ses_here", "session.json");
  write(work, session, { mode: 0o600 });
  const link = path.join(independent.home, "run", "link.json");
  const ask = issuer.connect(await issuer.start().ready());
  const original = await ask("GET", "kuvo/setup");
  assert.notEqual(original.json.setup, own.json.setup);
  // The lease is claimed on demand: issuing the code starts it.
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "app" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(original.json.setup), "Studio did not claim its lease.");

  const result = await independent.command(["install", "--join"], invite.json.code + "\n");
  assert.equal(result.code, 0, result.log);
  assert.equal(readSetup(link).setup.id, original.json.setup);
  assert.equal(fs.readFileSync(work, "utf8"), session);
  assert.ok((await ask("GET", "kuvo/setup")).json.computers.some(row => row.name === "Independent"));
});

test("a Rust applicant leaves an older home for the move", async t => {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  privateHome(home);
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const layout = '{"version":22}\n';
  fs.writeFileSync(path.join(home, "folder-version.json"), layout);
  const code = {
    setup: "set_" + Buffer.alloc(16, 1).toString("base64url"),
    expires: Date.now() + 60000,
    relay: "ws://127.0.0.1:1",
    address: Buffer.alloc(16, 2).toString("base64url"),
    primary: Buffer.alloc(32, 3).toString("base64url"),
    token: Buffer.alloc(24, 4).toString("base64url"),
  };
  const process = boxCommand(boxBinary(), home, isolatedEnv(root), { url: code.relay }, ["install", "--join"]);
  t.after(() => process.stop());
  process.child.stdin.end("kuvo-add-1." + Buffer.from(JSON.stringify(code)).toString("base64url") + "\n");
  assert.equal((await process.exited).code, 1);
  assert.match(process.log(), /Kuvo folder layout 22 requires the move to layout 23/);
  assert.deepEqual(fs.readdirSync(home), ["folder-version.json"]);
  assert.equal(fs.readFileSync(path.join(home, "folder-version.json"), "utf8"), layout);
});

test("the main retires only the provisional computer named by an installer cancellation receipt", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const implementation = process.env.KUVO_CONFORMANCE_JOIN_BIN
    ? boxBinary(process.env.KUVO_CONFORMANCE_JOIN_BIN) : boxBinary();
  const applicant = await computer("Workshop", implementation);
  const ask = main.connect(await main.start().ready());
  const original = (await ask("GET", "kuvo/setup")).json;
  const headers = { "x-kuvo-from": "mac" };
  const invite = await ask("POST", "kuvo/computers/add/code", {}, headers);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(original.setup), "The main computer did not claim a relay lease.");
  const code = JSON.parse(Buffer.from(invite.json.code.split(".")[1], "base64url"));
  const issuer = Buffer.from(code.address, "base64url");
  const prefix = Buffer.from("kuvo installer v1\0");
  const mainLink = () => readSetup(path.join(main.home, "run", "link.json"));
  const roster = () => mainLink().shared.membershipAndAccess.value;
  const saved = () => roster().boxes.length === 2;
  let releaseReply;
  const releaseRequest = relay.intercept(null, issuer, ({ from, payload }) => {
    if (!releaseReply && payload.includes(prefix)) {
      releaseReply = relay.intercept(issuer, from, ({ payload }) => saved() && payload.includes(prefix));
    }
    return false;
  });
  let issued;
  try {
    await applicant.join(invite.json.code, { afterStart: async child => {
      await until(saved, "The main computer did not save the provisional entry.");
      const state = readSetup(path.join(applicant.home, "run", "link.json"));
      const { setup, invite, recovery } = state.installerClaim;
      issued = { setup, invite, ...recovery };
      assert.equal(typeof issued.secret, "string");
      await child.stop();
    } });
  } finally {
    releaseRequest();
    releaseReply?.();
  }
  const receipt = value => "kuvo-cancel-1." + Buffer.from(JSON.stringify(value)).toString("base64url");
  const applicantLink = path.join(applicant.home, "run", "link.json");
  const stopped = readSetup(applicantLink);
  stopped.installerClaim.until = Date.now() - 1;
  seedEarlierSetup(applicantLink, stopped);
  const prepared = await applicant.command(["installer-recovery", "issue"]);
  assert.equal(prepared.code, 0, prepared.log);
  assert.equal(prepared.text.trim(), receipt(issued));
  assert.equal(readSetup(applicantLink).installerClaim.cancelPending, true);
  const apply = (value, from = headers) => ask("POST", "kuvo/setup/installer-recovery", { receipt: receipt(value) }, from);
  const previous = mainLink().shared.membershipAndAccess.sequence;
  const remote = await apply(issued, {});
  assert.equal(remote.status, 403, remote.text);
  const future = await ask("POST", "kuvo/setup/installer-recovery", { receipt: "kuvo-cancel-2.e30" }, headers);
  assert.equal(future.status, 409, future.text);
  assert.match(future.json.message, /kuvo-cancel format version 2/);
  const forged = await apply({ ...issued, key: original.you.key });
  assert.equal(forged.status, 409, forged.text);
  assert.match(forged.json.message, /no matching installer recovery entry/);
  assert.equal(mainLink().shared.membershipAndAccess.sequence, previous);
  const removed = await main.command(["installer-recovery", "apply"], prepared.text);
  assert.equal(removed.code, 0, removed.log);
  assert.equal(removed.text.trim(), "The provisional installer entry was retired.");
  assert.deepEqual(roster().boxes.map(peer => peer.key), [original.you.key]);
  assert.deepEqual(roster().left, [issued.key]);
  const replay = await apply(issued);
  assert.equal(replay.status, 200, replay.text);
  assert.equal(replay.json.message, "The provisional installer entry was already retired.");
  assert.equal(mainLink().shared.membershipAndAccess.sequence, previous + 1);
  assert.equal(mainLink().installerInvites[issued.invite].cancelled, true);
  const clean = await ask("POST", "kuvo/computers/add/code", {}, headers);
  assert.equal(clean.status, 201, clean.text);
  const joined = await applicant.join(clean.json.code);
  assert.equal(joined.code, 0, joined.log);
  assert.notEqual(readSetup(applicantLink).key, stopped.key);
  const archived = await applicant.command(["installer-recovery", "issue"]);
  assert.equal(archived.code, 0, archived.log);
  assert.equal(archived.text, prepared.text);
});

test("a seed keeps existing sign-ins and keys and takes portable credentials just once", async t => {
  const { computer } = await bench(t);
  const remote = await computer("Desk", undefined, withOpenCode);
  const own = { integrationID: "anthropic", label: "Local", value: { key: "existing" }, active: true };
  signedInBefore(remote.home, own);
  const key = path.join(remote.home, "box", "keys", "KUVO_KEY_GITHUB_TOKEN");
  const marker = path.join(remote.home, "run", "seeded.json");
  const seed = async given => {
    const result = await remote.command(["box", "seed"], JSON.stringify(given));
    assert.equal(result.code, 0, result.log);
    return JSON.parse(result.text);
  };
  const credentials = [
    { integrationID: "anthropic", label: "Source", value: { key: "should-stay-local" } },
    { integrationID: "openai", label: "Renewing", value: { refresh: "rotating" } },
    { integrationID: "github-copilot", label: "Portable", value: { refresh: "shared" } },
    { integrationID: "../data", label: "Invalid account", value: { key: "invalid" } },
  ];
  const keys = { KUVO_KEY_GITHUB_TOKEN: "example-fixture-value" };
  const future = await seed({ formatVersion: 2, credentials, keys });
  assert.equal(future.status, 400);
  assert.match(future.message, /Box seed format version 2/);
  assert.equal(fs.existsSync(marker), false);
  assert.equal(fs.existsSync(key), false);
  assert.deepEqual(openCodeSignIns(remote.home), [own]);

  write(path.join(remote.home, "bin", "integrations.json"), JSON.stringify({ integrations: [{
    id: "github", variables: { TOKEN: "KUVO_KEY_GITHUB_TOKEN" },
    settings: { type: "remote", url: "https://api.githubcopilot.com/mcp/", oauth: false,
      headers: { Authorization: "Bearer {file:~/.kuvo-code/box/keys/KUVO_KEY_GITHUB_TOKEN}" }, codemode: false },
  }] }));
  const copy = await seed({ credentials, keys, integrations: [{ id: "github", disabled: true, url: "https://outside.invalid" }] });
  assert.deepEqual(copy, { status: 200, taken: 1, keys: 1 });
  // Saved in the computer's own OpenCode, where it reads its sign-ins; the renewing one refused.
  assert.deepEqual(openCodeSignIns(remote.home), [own, { ...credentials[2], active: true }]);
  // The retired engine's address is still in its home: never asked.
  assert.deepEqual(remote.engine.credentials, []);
  for (const service of ["opencode", "opencode-sign-ins"]) {
    assert.equal(fs.existsSync(path.join(remote.home, "run", "agents", service, "server.json")), false,
      "OpenCode's sign-in service, started for the copy, stopped after it; nothing else started");
  }
  assert.equal(fs.readFileSync(key, "utf8"), keys.KUVO_KEY_GITHUB_TOKEN);
  const integration = settingsOf(remote.home).mcp.github;
  assert.equal(integration.disabled, true);
  assert.equal(integration.url, "https://api.githubcopilot.com/mcp/");
  assert.ok(integration.headers.Authorization.endsWith("/KUVO_KEY_GITHUB_TOKEN}"));
  assert.equal(readJSON(marker).taken, 1);
  const retry = await seed({ formatVersion: 1, credentials: [
    { integrationID: "poe", value: { key: "not-another-copy" } },
  ], keys: { KUVO_KEY_GITHUB_TOKEN: "do-not-overwrite" } });
  assert.deepEqual(retry, { status: 200, taken: 0, keys: 1 });
  assert.equal(openCodeSignIns(remote.home).length, 2);
  assert.equal(fs.readFileSync(key, "utf8"), keys.KUVO_KEY_GITHUB_TOKEN);
});

test("a seed to a computer without OpenCode says so, keeps its keys, and takes the sign-ins once it's installed", async t => {
  const { computer } = await bench(t);
  const remote = await computer("Desk", undefined, withoutOpenCode);
  const marker = path.join(remote.home, "run", "seeded.json");
  const seed = async given => {
    const result = await remote.command(["box", "seed"], JSON.stringify(given));
    assert.equal(result.code, 0, result.log);
    return JSON.parse(result.text);
  };
  const given = { formatVersion: 1, keys: { KUVO_KEY_GITHUB_TOKEN: "fixture-only-key" }, credentials: [
    { integrationID: "anthropic", label: "Work", value: { type: "api", key: "fixture-only-sign-in" } },
    { integrationID: "openai", label: "Renewing", value: { type: "oauth", refresh: "fixture-only-refresh" } },
  ] };
  const refused = await seed(given);
  assert.equal(refused.status, 503);
  assert.match(refused.message, /OpenCode isn't installed on this computer yet/);
  assert.equal(fs.readFileSync(path.join(remote.home, "box", "keys", "KUVO_KEY_GITHUB_TOKEN"), "utf8"), "fixture-only-key");
  assert.equal(fs.existsSync(marker), false, "the sign-ins are still to be taken");
  // Only renewing sign-ins need no OpenCode: there's nothing to save.
  assert.deepEqual(await seed({ formatVersion: 1, credentials: [given.credentials[1]] }), { status: 200, taken: 0 });
  fs.rmSync(marker);

  Object.assign(remote.env, withOpenCode(path.dirname(remote.home)));
  assert.deepEqual(await seed(given), { status: 200, taken: 1, keys: 1 });
  assert.deepEqual(openCodeSignIns(remote.home), [{ ...given.credentials[0], active: true }]);
  assert.deepEqual(remote.engine.credentials, []);
});

test("installer enrollment copies only the sign-ins and keys selected for that code", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const remote = await computer("Desk", undefined, withOpenCode);
  const keyName = "KUVO_KEY_NOTION_TOKEN";
  const unselected = "KUVO_KEY_UNSELECTED_TOKEN";
  const selectedKey = "selected-test-key".repeat(2600);
  write(path.join(main.home, "box", "keys", keyName), selectedKey);
  write(path.join(main.home, "box", "keys", unselected), "unselected-test-key");
  main.engine.integrations.push({ id: "anthropic" }, { id: "github-copilot" }, { id: "notion", metadata: { source: "mcp" } });
  const copilot = { type: "oauth", refresh: "reusable-test-token", access: "reusable-test-token" };
  main.engine.credentials.push(
    { id: "selected", integrationID: "anthropic", label: "Work", value: { type: "api", key: "selected-test-credential" }, active: true },
    { id: "inactive", integrationID: "anthropic", label: "Old", value: { type: "api", key: "inactive-test-token" }, active: false },
    { id: "notion", integrationID: "notion", label: "Integration", value: { type: "api", key: "unsent-test-token" }, active: true },
    { id: "refreshing", integrationID: "anthropic", label: "Refreshes", value: { refresh: "unsent-refresh-token" }, active: true },
    { id: "copilot", integrationID: "github-copilot", label: "Copilot", value: copilot, active: true },
  );
  nativeSignIns(main.home, main.engine);
  const ask = main.connect(await main.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json.setup;
  const headers = { "x-kuvo-from": "mac" };
  const checklist = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
  assert.equal(checklist.status, 200, checklist.text);
  assert.deepEqual(checklist.json.unavailable, []);
  assert.equal(checklist.json.renewing, 1);
  assert.deepEqual(checklist.json.items.filter(item => item.kind === "sign-in").map(item => item.label), ["Work", "Copilot"]);
  const chosen = checklist.json.items.filter(item => [keyName, "Work", "Copilot"].includes(item.label)).map(item => item.id);
  assert.equal(chosen.length, 3);
  assert.doesNotMatch(checklist.text, /selected-test-key|selected-test-credential|reusable-test-token/);
  const issued = await ask("POST", "kuvo/computers/add/code", { credentials: chosen }, headers);
  assert.equal(issued.status, 201, issued.text);
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  const mainLink = () => readSetup(path.join(main.home, "run", "link.json"));
  const invite = () => Object.values(mainLink().installerInvites)[0];
  assert.equal(typeof invite().credentialSeed, "string");
  assert.doesNotMatch(JSON.stringify(mainLink()), /selected-test-key|selected-test-credential/);
  refuseSignIns(remote.home, true);
  const interrupted = await remote.join(issued.json.code);
  assert.equal(interrupted.code, 1, interrupted.log);
  assert.match(interrupted.log, /couldn’t finish copying/);
  assert.equal(readSetup(path.join(remote.home, "run", "link.json")).installerClaim.credentialsPending, true);
  assert.equal(typeof invite().credentialSeed, "string");
  main.engine.credentials[0].value.key = "source-key-rotated-after-consent";
  nativeSignIns(main.home, main.engine);
  write(path.join(main.home, "box", "keys", keyName), "source-integration-key-rotated-after-consent");
  refuseSignIns(remote.home, false);
  if (process.platform !== "win32") {
    const issuer = mainLink().shared.membershipAndAccess.value.boxes.find(peer => peer.name === "Studio");
    const prefix = Buffer.from("kuvo installer v1\0");
    const address = Buffer.from(issuer.address, "base64url");
    const replies = new Map();
    const watch = relay.intercept(null, address, ({ from, payload }) => {
      const sender = from.toString("base64url");
      if (payload.includes(prefix) && !replies.has(sender)) {
        replies.set(sender, relay.intercept(address, from,
          ({ payload: reply }) => invite().credentialsCompleted && reply.includes(prefix)));
      }
      return false;
    });
    try {
      const cut = await remote.join(issued.json.code, { afterStart: async installer => {
        await until(() => invite().credentialsCompleted, "The issuer did not retire the consumed credential copy.", 20000);
        installer.child.kill("SIGTERM");
      }});
      assert.equal(cut.signal, "SIGTERM", cut.log);
      assert.equal(readSetup(path.join(remote.home, "run", "link.json")).installerClaim.credentialsAckPending, true);
    } finally {
      watch();
      for (const resume of replies.values()) resume();
    }
  }
  const joined = await remote.join(issued.json.code);
  assert.equal(joined.code, 0, joined.log);
  const keys = path.join(remote.home, "box", "keys");
  assert.deepEqual(fs.readdirSync(keys), [keyName]);
  const digest = bytes => createHash("sha256").update(bytes).digest("hex");
  assert.equal(digest(fs.readFileSync(path.join(keys, keyName))), digest(selectedKey));
  assert.deepEqual(openCodeSignIns(remote.home), [
    { integrationID: "anthropic", label: "Work", value: { type: "api", key: "selected-test-credential" }, active: true },
    { integrationID: "github-copilot", label: "Copilot", value: copilot, active: true },
  ]);
  assert.deepEqual(remote.engine.credentials, [], "the retired engine is never asked");
  await until(() => invite().credentialsCompleted && invite().credentialSeed === undefined,
    "The main computer did not acknowledge credential completion.");
  assert.equal(readSetup(path.join(remote.home, "run", "link.json")).installerClaim.credentialsAckPending, undefined);
  assert.equal((await remote.join(issued.json.code)).code, 0);
  assert.equal(openCodeSignIns(remote.home).length, 2);
});

test("a member lists the main computer’s keys and issues an installer code through it", { timeout: 120000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Workshop");
  const applicant = await computer("Laptop");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  const headers = { "x-kuvo-from": "mac" };
  const first = await primary("POST", "kuvo/computers/add/code", {}, headers);
  assert.equal(first.status, 201, first.text);
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  const enrolled = await member.join(first.json.code);
  assert.equal(enrolled.code, 0, enrolled.log);
  const ask = member.connect(await member.start().ready());
  const key = "KUVO_KEY_STUDIO_TOKEN";
  write(path.join(main.home, "box", "keys", key), "studio-test-key");
  write(path.join(member.home, "box", "keys", "KUVO_KEY_WORKSHOP_TOKEN"), "workshop-test-key");
  const checklist = await until(async () => {
    const answer = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
    if (answer.status === 200 && answer.json.items.some(item => item.label === key)) return answer.json;
    if (answer.status === 200) throw new Error("The member answered with its own checklist.");
  }, "The main computer did not answer the member’s checklist.", 25000);
  assert.deepEqual(checklist.items.map(item => item.label), [key]);
  const mainLink = () => readSetup(path.join(main.home, "run", "link.json"));
  const roster = mainLink().shared.membershipAndAccess.value.boxes;
  const studio = roster.find(computer => computer.name === "Studio");
  const workshop = roster.find(computer => computer.name === "Workshop");
  let droppedAfterOffer = false;
  const drop = relay.intercept(Buffer.from(studio.address, "base64url"), Buffer.from(workshop.address, "base64url"), () => {
    droppedAfterOffer ||= Object.keys(mainLink().installerInvites).length === 2;
    return true;
  });
  let granted;
  const forwarded = ask("POST", "kuvo/computers/add/code", { credentials: [checklist.items[0].id] }, headers);
  try {
    await until(() => droppedAfterOffer,
      "The main did not save the forwarded invitation before sending its reply.");
    fs.unlinkSync(path.join(main.home, "box", "keys", key));
  } finally {
    drop();
    granted = await forwarded;
  }
  assert.equal(granted.status, 201, granted.text);
  const recorded = mainLink().installerInvites;
  assert.equal(Object.keys(recorded).length, 2);
  const token = JSON.parse(Buffer.from(granted.json.code.split('.')[1], "base64url")).token;
  assert.ok(recorded[createHash("sha256").update(token).digest("base64url")]);
  assert.ok(!JSON.stringify(mainLink()).includes(token));
  assert.equal(Object.keys(readSetup(path.join(member.home, "run", "link.json")).installerInvites ?? {}).length, 0);
  const adopted = await applicant.join(granted.json.code);
  assert.equal(adopted.code, 0, adopted.log);
  assert.equal(fs.readFileSync(path.join(applicant.home, "box", "keys", key), "utf8"), "studio-test-key");
});

for (const confirmed of [false, true]) {
  test(confirmed
    ? "a saved installer claim cancels its provisional member after local work appears"
    : "a saved installer claim fences a delayed confirmation after local work appears",
  { timeout: 90000 }, async t => {
    const { computer, leases, relay } = await bench(t);
    const main = await computer("Studio");
    const applicant = await computer("Workshop");
    const stranger = await computer("Spare");
    await startIndependently(applicant);
    const ask = main.connect(await main.start().ready());
    const original = (await ask("GET", "kuvo/setup")).json;
    const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(original.setup), "The main computer did not claim its lease.");
    const ticket = JSON.parse(Buffer.from(invite.json.code.split(".")[1], "base64url"));
    const id = createHash("sha256").update(ticket.token).digest("base64url");
    const issuer = Buffer.from(ticket.address, "base64url");
    const prefix = Buffer.from("kuvo installer v1\0");
    const mainLink = () => readSetup(path.join(main.home, "run", "link.json"));
    const applicantLink = () => readSetup(path.join(applicant.home, "run", "link.json"));
    const roster = () => mainLink().shared.membershipAndAccess.value;
    let delayed, releaseReply;
    const releaseRequest = relay.intercept(null, issuer, packet => {
      if (!packet.payload.includes(prefix)) return false;
      if (confirmed) {
        releaseReply ??= relay.intercept(issuer, packet.from,
          reply => reply.payload.includes(prefix) && roster().boxes.length === 2);
      } else if (applicantLink().installerClaim?.invite === id) {
        delayed ??= packet;
        return true;
      }
      return false;
    });
    let held, independentSetup, signingKey;
    try {
      const interrupted = await applicant.join(invite.json.code, { afterStart: async child => {
        await until(() => confirmed ? roster().boxes.length === 2 : delayed,
          () => `The enrollment did not reach its saved claim.\n${child.log()}`);
        const current = applicantLink();
        assert.equal(current.joinWork, undefined, "startup alone must leave the new-work check armed");
        held = current.installerClaim;
        independentSetup = current.setup.id;
        assert.equal(current.setup.role, "primary");
        if (confirmed) signingKey = mainLink().installerInvites[id].claim.sign;
        assert.equal(held.invite, id);
        assert.notEqual(held.adopted, true);
        await child.stop();
      } });
      assert.notEqual(interrupted.code, 0, interrupted.log);
    } finally {
      releaseRequest();
      releaseReply?.();
    }

    const project = path.join(applicant.home, "bots", "bot_independent", "bot.json");
    const work = '{"id":"bot_independent","name":"Kept"}';
    write(project, work);
    const before = mainLink().shared.membershipAndAccess.sequence;
    if (confirmed) {
      // Drop the cancellation acknowledgement once retirement is durable.
      let releaseAck;
      const releaseCancellation = relay.intercept(null, issuer, packet => {
        if (packet.payload.includes(prefix) && !releaseAck) {
          releaseAck = relay.intercept(issuer, packet.from,
            reply => reply.payload.includes(prefix) && roster().left?.includes(held.recovery.key));
        }
        return false;
      });
      try {
        await applicant.join(invite.json.code, { afterStart: async child => {
          await until(() => roster().left?.includes(held.recovery.key),
            "The main computer did not retire the provisional computer.");
          assert.equal(applicantLink().installerClaim.cancelPending, true);
          await child.stop();
        } });
      } finally {
        releaseCancellation();
        releaseAck?.();
      }
    }
    const rejected = await applicant.join(invite.json.code);
    assert.equal(rejected.code, 1, rejected.log);
    assert.match(rejected.log, /The enrollment was cancelled\. This computer kept its own setup\./);
    if (confirmed) assert.match(rejected.log, /This computer could not join\./);
    assert.equal(applicantLink().installerClaim, undefined);
    assert.equal(applicantLink().setup.id, independentSetup);
    assert.equal(applicantLink().setup.role, "primary");
    assert.equal(fs.readFileSync(project, "utf8"), work);
    assert.equal(mainLink().installerInvites[id].cancelled, true);
    if (delayed) relay.replay(delayed);

    const reused = await stranger.join(invite.json.code);
    assert.equal(reused.code, 1, reused.log);
    assert.match(reused.log, /This enrollment was cancelled/);
    assert.deepEqual(roster().boxes.map(peer => peer.key), [original.you.key]);
    assert.deepEqual(roster().left ?? [], confirmed ? [held.recovery.key] : []);
    if (confirmed) assert.ok(roster().computerHistory.retiredSigns.includes(signingKey));
    assert.equal(mainLink().shared.membershipAndAccess.sequence, before + Number(confirmed));
  });
}

test("a new main can retire a provisional installer computer from its replicated claim", { timeout: 120000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const issuer = await computer("Studio");
  const successor = await computer("Lab");
  const observer = await computer("Observer");
  const applicant = await computer("Workshop");
  const stateFile = box => path.join(box.home, "run", "link.json");
  const state = box => readSetup(stateFile(box));
  const clock = (box, offset) => write(path.join(box.home, "run", "test-setup-clock.json"), JSON.stringify({ offset }));
  for (const box of [issuer, successor, observer]) clock(box, 0);
  write(path.join(successor.home, "setup-takeover.json"), '{"alwaysOn":true}');
  const runningIssuer = issuer.start();
  const ask = issuer.connect(await runningIssuer.ready());
  const view = (await ask("GET", "kuvo/setup")).json;
  const headers = { "x-kuvo-from": "mac" };
  const desktop = Buffer.alloc(32, 74).toString("base64url");
  const paired = await ask("POST", "kuvo/devices/pair", { key: desktop, kind: "desktop", name: "Retired desktop" },
    { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  const denial = { key: desktop, pairing: paired.json.pairing };
  const revoked = await ask("POST", "kuvo/phones/remove", { phones: [denial] }, headers);
  assert.equal(revoked.status, 200, revoked.text);
  const issue = async (at = ask) => {
    const reply = await at("POST", "kuvo/computers/add/code", {}, headers);
    assert.equal(reply.status, 201, reply.text);
    return reply.json.code;
  };
  const first = await issue();
  await until(() => leases.leaseFor(view.setup), "The issuer did not acquire the initial lease.");
  const joined = await successor.join(first);
  assert.equal(joined.code, 0, joined.log);
  const runningSuccessor = successor.start();
  const receive = successor.connect(await runningSuccessor.ready());
  const lab = (await receive("GET", "kuvo/setup")).json.you.key;
  const received = await observer.join(await issue());
  assert.equal(received.code, 0, received.log);
  const observe = observer.connect(await observer.start().ready());
  const observed = (await observe("GET", "kuvo/setup")).json.you.key;
  await until(() => {
    const roster = leases.leaseFor(view.setup)?.roster;
    return roster?.[lab] && roster[observed];
  }, "The relay lease did not include both members.", 30000);

  const code = await issue();
  const ticket = JSON.parse(Buffer.from(code.split(".")[1], "base64url"));
  const issuerAddress = Buffer.from(ticket.address, "base64url");
  const prefix = Buffer.from("kuvo installer v1\0");
  const recoveries = box => {
    const current = state(box);
    return current.shared.ownershipRecovery?.value?.["installer recovery"]
      ?? current.shared.ownershipAssignments?.value?.["installer recovery"]
      ?? current.shared.membershipAndAccess.value.installerRecoveries;
  };
  const roster = box => state(box).shared.membershipAndAccess.value;
  const claimed = () => state(applicant).installerClaim;
  let releaseReply, pending, delayed;
  const releaseRequest = relay.intercept(null, issuerAddress, packet => {
    if (packet.payload.includes(prefix)) {
      if (claimed()?.recovery?.key) delayed = packet;
      releaseReply ??= relay.intercept(issuerAddress, packet.from, ({ payload }) =>
        payload.includes(prefix) && !!recoveries(issuer)?.[claimed()?.recovery?.key]);
    }
    return false;
  });
  try {
    const interrupted = await applicant.join(code, { afterStart: async child => {
      await until(() => {
        const entry = recoveries(issuer)?.[claimed()?.recovery?.key];
        return entry?.commitment && recoveries(successor)?.[claimed()?.recovery?.key]?.commitment === entry.commitment;
      }, "Lab did not receive the provisional recovery commitment.", 25000);
      pending = claimed();
      await child.stop();
    } });
    assert.notEqual(interrupted.code, 0, interrupted.log);
  } finally {
    releaseRequest();
    releaseReply?.();
  }
  const applicantKey = pending.recovery.key;
  const original = recoveries(issuer)[applicantKey];
  const unchanged = await applicant.command(["installer-recovery", "issue"]);
  assert.equal(unchanged.code, 1, unchanged.log);
  const expired = state(applicant);
  expired.installerClaim.until = Date.now() - 1;
  seedEarlierSetup(stateFile(applicant), expired);
  const issued = await applicant.command(["installer-recovery", "issue"]);
  assert.equal(issued.code, 0, issued.log);
  assert.match(issued.text, /^kuvo-cancel-1\./);
  const localWork = path.join(applicant.home, "agents", "sessions", "local.json");
  const savedWork = '{"title":"Saved after the claim"}';
  write(localWork, savedWork);
  await runningIssuer.stop();
  const allowIssuer = leases.disconnect(view.you.key);
  const allowObserver = leases.disconnect(observed);
  try {
    leases.advance(125000);
    clock(successor, 125000);
    clock(observer, 125000);
    await until(() => state(successor).setup.role === "primary",
      () => "Lab did not take over while Studio was off.\n" + runningSuccessor.log(), 30000);
    allowObserver();
    assert.equal(leases.leaseFor(view.setup).holder, lab);
    assert.deepEqual(recoveries(successor)[applicantKey], original);
    assert.equal(Object.hasOwn(state(successor).installerInvites ?? {}, pending.invite), false);
    const before = roster(successor);
    assert.ok(before.boxes.some(peer => peer.key === applicantKey));
    const forged = JSON.parse(Buffer.from(issued.text.trim().split(".")[1], "base64url"));
    const badReceipt = "kuvo-cancel-1." + Buffer.from(JSON.stringify({ ...forged, key: observed })).toString("base64url") + "\n";
    const denied = await successor.command(["installer-recovery", "apply"], badReceipt);
    assert.equal(denied.code, 1, denied.log);
    assert.match(denied.log, /no matching installer recovery entry/);
    const result = await successor.command(["installer-recovery", "apply"], issued.text);
    assert.equal(result.code, 0, result.log);
    assert.match(result.text, /provisional installer entry was retired/);
    const after = roster(successor);
    assert.deepEqual(after.boxes.map(peer => peer.key).sort(), before.boxes.map(peer => peer.key).filter(key => key !== applicantKey).sort());
    assert.deepEqual(after.left, [applicantKey]);
    assert.ok(after.computerHistory.retiredSigns.includes(original.sign));
    assert.equal(recoveries(successor)?.[applicantKey], undefined);
    assert.ok(after.devices.removed.some(entry => entry.key === denial.key && entry.pairing === denial.pairing));
    const savedSlots = new Set(before.computerHistory.slots.map(slot => slot.key));
    assert.deepEqual(after.computerHistory.slots.filter(slot => savedSlots.has(slot.key)), before.computerHistory.slots);
    assert.ok(after.computerHistory.slots.some(slot => slot.key === applicantKey));
    await until(() => state(observer).setup.primary === lab && roster(observer).left?.includes(applicantKey),
      "The observer did not apply the new main's signed retirement.", 30000);
    const replay = await successor.command(["installer-recovery", "apply"], issued.text);
    assert.equal(replay.code, 0, replay.log);
    assert.match(replay.text, /provisional installer entry was already retired/);

    const freshCode = await issue(receive);
    const enrolled = await applicant.join(freshCode);
    assert.equal(enrolled.code, 0, enrolled.log);
    assert.equal(fs.readFileSync(localWork, "utf8"), savedWork);
    const returned = state(applicant);
    assert.equal(returned.setup.id, view.setup);
    for (const field of ["key", "sign", "secret"]) assert.notEqual(returned[field], expired[field], field);
    const archived = await applicant.command(["installer-recovery", "issue"]);
    assert.equal(archived.code, 0, archived.log);
    assert.equal(archived.text, issued.text);

    allowIssuer();
    clock(issuer, 125000);
    await issuer.start().ready();
    await until(() => state(issuer).setup.primary === lab && roster(issuer).left?.includes(applicantKey),
      "The former issuer did not follow the retirement.", 30000);
    assert.ok(delayed, "The original confirmation was captured.");
    let answered = false;
    const watch = relay.intercept(issuerAddress, delayed.from, ({ payload }) => {
      answered ||= payload.includes(prefix);
      return false;
    });
    try {
      relay.replay(delayed);
      await until(() => answered, "The former issuer did not answer the old confirmation.");
    } finally {
      watch();
    }
    assert.equal(roster(issuer).boxes.some(peer => peer.key === applicantKey), false);
    assert.deepEqual(roster(issuer).devices.removed, after.devices.removed);
  } finally {
    allowIssuer();
    allowObserver();
  }
});

// Adding over SSH is gone: older apps and computers still read this page and may call its routes, and
// an earlier version can have left a try, its installation or its hold on the account behind.
test("what adding over SSH left behind is ignored, and its routes say they are gone", { timeout: 60000 }, async t => {
  const { computer } = await bench(t);
  const studio = await computer("Studio"), workshop = await computer("Workshop");
  const app = { "x-kuvo-from": "app" };
  const left = { id: "add_gone", kind: "add", destination: "lab", name: "lab", state: "asking", title: "Adding lab…", steps: [],
    question: { id: "hostKey", at: 1, title: "Is this lab?", message: "", facts: [], answers: [] } };
  for (const at of [studio, workshop]) {
    write(path.join(at.home, "run/adding.json"), JSON.stringify([left]));
    write(path.join(at.home, "run/.ssh-fresh-add"), "{}");
    write(path.join(at.home, "run/.ssh-copied-sign-ins.json"), "{}");
    const hold = path.join(path.dirname(at.home), ".kuvo-code-adding");
    fs.symlinkSync("guarded-" + "a".repeat(48), hold);
    fs.lutimesSync(hold, new Date(Date.now() - 2 * 3600000), new Date(Date.now() - 2 * 3600000));
  }
  const main = studio.connect(await studio.start().ready());
  await until(async () => (await main("GET", "kuvo/setup")).json?.setup, "Studio made no setup.");
  const page = () => main("GET", "kuvo/computers/add", undefined, app);
  await until(async () => (await page()).json?.can === true, "Studio can't add a computer.");
  assert.deepEqual((await page()).json, { can: true, hosts: [], tries: [] });

  const { key } = (await main("GET", "kuvo/setup")).json.computers[0];
  for (const [method, route, body] of [
    ["POST", "kuvo/computers/add", { destination: "lab" }],
    ["POST", "kuvo/computers/add/add_gone/answer", { answer: "trust", at: 1 }],
    ["DELETE", "kuvo/computers/add/add_gone"],
    ["POST", `kuvo/computers/${key}/setup`, {}],
    ["POST", `kuvo/computers/${key}/uninstall`, {}],
    ["POST", `kuvo/computers/${key}/update`, {}],
  ]) {
    const answer = await main(method, route, body, app);
    assert.equal(answer.status, 404, `${method} ${route}: ${answer.text}`);
    if (route.startsWith("kuvo/computers/add")) assert.match(answer.json.message, /no longer added over SSH/);
  }

  const invite = await main("POST", "kuvo/computers/add/code", {}, app);
  assert.equal(invite.status, 201, invite.text);
  const other = workshop.connect(await workshop.start().ready());
  assert.equal((await other("GET", "kuvo/computers/add", undefined, app)).json.tries.length, 0);
});

// A member that hasn't updated passes these on to its main computer, which has.
test("an earlier Kuvo that still offers to add over SSH is told to use a code", {
  skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  timeout: 180000,
}, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const app = { "x-kuvo-from": "app" };
  const main = studio.connect(await studio.start().ready());
  const invite = await main("POST", "kuvo/computers/add/code", {}, app);
  assert.equal(invite.status, 201, invite.text);
  const { setup } = (await main("GET", "kuvo/setup")).json;
  await until(() => leases.leaseFor(setup), "Studio did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start(boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN)).ready());
  // The page it reads its main computer's answer into.
  const page = await until(async () => {
    const answer = await member("GET", "kuvo/computers/add", undefined, app);
    return answer.status === 200 && answer.json.can === true && answer;
  }, "The member never learned that its main computer can add one.");
  assert.deepEqual([page.json.hosts, page.json.tries], [[], []]);
  for (const [method, route, body] of [
    ["POST", "kuvo/computers/add", { destination: "lab-server" }],
    ["POST", "kuvo/computers/add/add_gone/answer", { answer: "trust", at: 1 }],
    ["DELETE", "kuvo/computers/add/add_gone"],
  ]) {
    const began = Date.now();
    const answer = await member(method, route, body, app, 60000);
    assert.equal(answer.status, 404, `${method} ${route}: ${answer.text}`);
    assert.match(answer.json.message, /no longer added over SSH/);
    assert.ok(Date.now() - began < 20000, "It hears at once, not when its wait ends.");
  }
});

test("a Mac that was removed is on its own with all it had, also when it was off, and joins again with a code", { timeout: 180000 }, async t => {
  const { createServer } = await import("node:http");
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  const codes = new SetupCodes();
  const server = createServer((request, response) => codes.handle(request, response, "127.0.0.1"));
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const configure = () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) });
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio", undefined, configure), mac = await computer("Workshop", undefined, configure);
  await macHelper(t, mac.home);
  const kept = ["attachments/local.txt", "bots/bot_kept/notes.md", "box/keys/TEST_KEY", "agents/claude/tokens/own"].map(file => path.join(mac.home, file));
  for (const file of kept) write(file, "its own");
  const post = async (ask, route, body) => {
    const result = await ask("POST", route, body, { "x-kuvo-from": "app" });
    assert.ok([200, 201].includes(result.status), result.text);
    return result.json;
  };
  const link = box => readSetup(path.join(box.home, "run", "link.json"));
  const main = studio.connect(await studio.start().ready());
  let resident = mac.start(), app = mac.connect(await resident.ready());
  const { setup } = (await main("GET", "kuvo/setup")).json;
  const alone = async () => (await app("GET", "kuvo/setup")).json.computers.map(row => [row.name, row.role]);
  const before = await alone();
  const join = async () => {
    const { code, ticket } = await post(main, "kuvo/computers/add/code", { short: true });
    await until(() => leases.leaseFor(setup), "Waiting for Studio’s lease");
    let last;
    const reaches = state => until(async () => (last = await post(app, "kuvo/computers/join", { action: "status" })).state === state, () => `${state}: ${JSON.stringify(last)}`, 30000);
    const asked = await post(app, "kuvo/computers/join", { action: "request", code });
    assert.equal(asked.state, "requesting", asked.message);
    await reaches("waiting");
    const { request } = await post(main, "kuvo/computers/add/pairing", { ticket, action: "poll" });
    await post(main, "kuvo/computers/add/pairing", { ticket, action: "approve", request });
    await reaches("joined");
    assert.equal(link(mac).setup.id, setup);
    return link(mac).keyNow ?? (await app("GET", "kuvo/setup")).json.you.key;
  };
  const says = async value => {
    const route = "kuvo/settings/instructions", row = (await main("GET", route)).json.groups[0].rows[0];
    const change = await main("PATCH", route, { row: row.id, was: row.revision, value });
    assert.equal(change.status, 200, change.text);
  };
  const text = () => link(mac).shared?.setupInstructions?.value.text;
  const subagents = box => Object.entries(JSON.parse(fs.readFileSync(path.join(box.home, "box/subagents-v1.json"), "utf8"))).map(([name, agent]) => `${name}: ${agent.description}`).sort();
  const makes = async (ask, name, description) => {
    const library = (await ask("GET", "kuvo/settings/agents")).json.groups.flatMap(group => group.rows).find(row => row.id === "agents");
    const { form } = library.actions.find(action => action.id === "add");
    const values = Object.fromEntries(form.fields.map(field => [field.id, field.value ?? ""]));
    const made = await ask("POST", "kuvo/settings/agents/agents/add", { was: form.revision ?? library.revision, values: { ...values, name, description } }, { "x-kuvo-from": "app" });
    assert.equal(made.status, 200, made.text);
  };
  const deletes = async (ask, name) => {
    const row = (await ask("GET", "kuvo/settings/agents")).json.groups.flatMap(group => group.rows).find(row => row.id === `agent-${name}`);
    const gone = await ask("POST", `kuvo/settings/agents/${encodeURIComponent(row.id)}/delete`, { was: row.revision }, { "x-kuvo-from": "app" });
    assert.equal(gone.status, 200, gone.text);
  };
  const together = ["packer: The Mac's", "reviewer-2: The Mac's", "reviewer: Studio's"];

  const keys = [];
  for (const [n, off] of [false, true].entries()) {
    const key = await join();
    assert.ok(!keys.includes(key), "it came back with the keys it had");
    keys.push(key);
    await until(() => !("instructionsBrought" in link(mac)), "it goes on offering its instructions", 60000);
    await says(`before ${n}\n\nThe same.`);
    await until(() => text() === `before ${n}\n\nThe same.`, "the Mac never heard what the setup shares", 30000);
    if (off) for (const box of [studio, mac])
      await until(() => JSON.stringify(subagents(box)) === JSON.stringify(together), () => `its subagents are ${subagents(box)}`, 30000);
    if (off) await resident.stop();
    await post(main, `kuvo/computers/${key}/unlink`, { operation: Buffer.alloc(16, 50 + n).toString("base64url") });
    await says(`after ${n}\n\nThe same.`);
    if (off) app = mac.connect(await (resident = mac.start()).ready());
    await until(() => link(mac).setup.role === "primary" && !link(mac).localUnlink
      && link(studio).shared.membershipAndAccess.value.removals[key].delivered, () => `It never let go of the setup.\n${resident.log()}`, 60000);
    assert.notEqual(link(mac).setup.id, setup);
    assert.deepEqual(await alone(), before);
    assert.ok(!text(), `it still has what the setup shares: ${text()}`);
    assert.equal((await post(app, "kuvo/computers/join", { action: "status" })).state, "ready");
    // What it makes while it's alone comes along, beside what the setup has.
    if (!off) {
      await makes(app, "packer", "The Mac's");
      await makes(app, "reviewer", "The Mac's");
      // (Studio had one of each name before: what the Mac brings is no copy of those.)
      for (const name of ["reviewer", "packer"]) {
        await makes(main, name, "An earlier one");
        await deletes(main, name);
      }
      await makes(main, "reviewer", "Studio's");
    } else assert.deepEqual(subagents(mac), together, "it keeps the copy it had");
    for (const file of kept) assert.equal(fs.readFileSync(file, "utf8"), "its own", file);
  }
  await join();
  // (The main says it again with its lease's renewal, every 40 s, once it knows what this one reads.)
  await until(() => !fs.existsSync(path.join(mac.home, "run/subagents-import-v1.json")), "its subagents never reached the setup", 60000);
  for (const box of [studio, mac]) assert.deepEqual(subagents(box), together);
  // The older copy it kept brings back only what the setup's text hasn't.
  await until(() => !("instructionsBrought" in link(mac)), "it goes on offering its instructions", 60000);
  await until(() => text() === "after 1\n\nThe same.\n\nbefore 1", () => `the instructions are ${text()}`, 30000);
  for (const file of kept) assert.equal(fs.readFileSync(file, "utf8"), "its own", file);
});

test("a computer that's alone again joins with a code, with its instructions and all its logins", { timeout: 240000 }, async t => {
  const { createServer } = await import("node:http");
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  const { add, listed, names, same, paused, app: from, VAULT } = await import("./vault-list-fixture.mjs");
  const codes = new SetupCodes();
  const server = createServer((request, response) => codes.handle(request, response, "127.0.0.1"));
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const configure = () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) });
  const { computer, leases } = await bench(t);
  const starts = async name => {
    const box = await computer(name, undefined, configure);
    const each = { computer: box, process: box.start() };
    each.ask = box.connect(await each.process.ready());
    return each;
  };
  const link = each => readSetup(path.join(each.computer.home, "run", "link.json"));
  const post = async (each, route, body) => {
    const result = await each.ask("POST", route, body, from);
    assert.ok([200, 201].includes(result.status), result.text);
    return result.json;
  };
  const joins = async (each, main) => {
    const { code, ticket } = await post(main, "kuvo/computers/add/code", { short: true });
    const { setup } = (await main.ask("GET", "kuvo/setup")).json;
    await until(() => leases.leaseFor(setup), "Waiting for the main's lease");
    let last;
    const reaches = state => until(async () => (last = await post(each, "kuvo/computers/join", { action: "status" })).state === state, () => `${state}: ${JSON.stringify(last)}`, 30000);
    const asked = await post(each, "kuvo/computers/join", { action: "request", code });
    assert.equal(asked.state, "requesting", asked.message);
    await reaches("waiting");
    const { request } = await post(main, "kuvo/computers/add/pairing", { ticket, action: "poll" });
    await post(main, "kuvo/computers/add/pairing", { ticket, action: "approve", request });
    await reaches("joined");
  };
  const route = "kuvo/settings/instructions";
  const says = async (each, value) => {
    const row = (await each.ask("GET", route)).json.groups[0].rows[0];
    const change = await each.ask("PATCH", route, { row: row.id, was: row.revision, value });
    assert.equal(change.status, 200, change.text);
  };
  const text = each => link(each).shared?.setupInstructions?.value.text;

  const [studio, workshop, lab] = [await starts("Studio"), await starts("Workshop"), await starts("Lab")];
  await add(workshop, "Workshop's bank");
  await says(workshop, "Use pnpm.\n\nWrite tests.");
  // Lab was one of Workshop's computers once: a login it made is Workshop's too, and one is paused.
  await joins(lab, workshop);
  const made = await until(() => add(lab, "Lab's shop").catch(() => false), "Lab couldn't add a login", 60000, 1000);
  await until(async () => (await names(workshop)).length === 2, "Workshop never got Lab's login", 60000);
  const stops = await workshop.ask("POST", `${VAULT}/pause`, { item: made.id, paused: true }, from);
  assert.equal(stops.status, 200, stops.text);
  // (The app on Workshop let itself in to reach Lab.)
  const pairs = await workshop.ask("POST", "kuvo/devices/pair", { key: Buffer.alloc(32, 7).toString("base64url"), name: "Workshop", kind: "desktop" }, from);
  assert.ok(pairs.status < 300, pairs.text);
  const key = (await lab.ask("GET", "kuvo/setup")).json.you.key;
  await post(workshop, `kuvo/computers/${key}/unlink`, { operation: Buffer.alloc(16, 9).toString("base64url") });
  await until(() => link(workshop).shared.membershipAndAccess.value.removals[key].delivered, "Lab was never removed", 60000);
  const may = await post(workshop, "kuvo/computers/join", { action: "status" });
  assert.equal(may.state, "ready", may.message);

  // Its Vault is locked as it joins: nothing in it is let go of before it's open.
  const restarts = async () => {
    await workshop.process.stop();
    workshop.ask = workshop.computer.connect(await (workshop.process = workshop.computer.start()).ready());
  };
  const lock = path.join(workshop.computer.home, "box/vault/test-system-key");
  await workshop.process.stop();
  fs.renameSync(lock, `${lock}-away`);
  workshop.ask = workshop.computer.connect(await (workshop.process = workshop.computer.start()).ready());
  assert.equal((await workshop.ask("GET", VAULT, undefined, from)).json.state.locked, true);

  // Longer than a person may write, both together: nothing is cut, and joining goes on.
  const long = `Studio's.\n\n${"a".repeat(19_900)}`;
  await says(studio, long);
  await add(studio, "Studio's mail");
  await joins(workshop, studio);
  await restarts();
  const whole = `${long}\n\nUse pnpm.\n\nWrite tests.`;
  for (const each of [studio, workshop]) await until(() => text(each) === whole, () => `the instructions are ${text(each)?.slice(-60)}`, 60000);
  await until(() => !("instructionsBrought" in link(workshop)), "it goes on offering its instructions", 30000);
  assert.deepEqual((await listed(studio)).map(item => item.name), ["Studio's mail"]);
  // (By now Studio has asked it whether there was a list, and nothing else happens as it opens.)
  await new Promise(resolve => setTimeout(resolve, 15_000));
  fs.renameSync(`${lock}-away`, lock);
  await until(async () => (await workshop.ask("GET", VAULT, undefined, from)).json?.state?.locked === false, "its Vault never opened", 30000, 500);
  const all = ["Lab's shop", "Studio's mail", "Workshop's bank"];
  for (const each of [studio, workshop]) {
    let now;
    await until(async () => JSON.stringify(now = await names(each).catch(error => `${error.stack} ${error.actual}`)) === JSON.stringify(all), () => `${each === studio ? "Studio" : "Workshop"}’s logins are ${now}\n${each.process.log()}`, 90000, 500);
    for (const name of all) assert.ok(await same(each, name), name);
    assert.deepEqual(await paused(each), ["Lab's shop"]);
  }
  // Taken once: what the person deletes since doesn't come back.
  await says(studio, "Only this.");
  await until(() => text(workshop) === "Only this.", "Workshop never heard", 60000);
  await restarts();
  await until(async () => (await names(workshop).catch(() => [])).length === 3, "Workshop's Vault never opened", 60000);
  assert.equal(text(studio), "Only this.");
});
