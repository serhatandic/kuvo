// Account purchase scenarios: a private service, never a real payment or account.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import { createHash } from "node:crypto";
import http from "node:http";
import path from "node:path";
import { describe, test } from "node:test";
import { useService, serviceBase, clock, MINUTE, mail, call as serviceCall } from "../../account/test/http.ts";
import { bench } from "./bench.mjs";
import { boxBinary, openLine, until } from "./adapter.mjs";
import { setTimeout as sleep } from "node:timers/promises";
import { accountStandIn } from "./account-stand-in.mjs";

for (const remote of [false, true]) test((remote ? "peer " : "") + "rental exports renew expired links without restarting or mixing snapshots", { timeout: 60000 }, async t => {
  const parts = ["first part", "second part", "last file"];
  let revision, requests, change, revoked, expireAgain;
  const reset = (mutate = () => {}) => { revision = 0; requests = []; change = mutate; revoked = expireAgain = false; };
  const storage = http.createServer((req, res) => {
    assert.equal(req.headers.authorization, undefined);
    assert.equal(req.headers.referer, undefined);
    if (req.url === "/2/1/redirect?sig=secret") {
      requests.push(req.url);
      return res.writeHead(302, {location: "/2/1"}).end();
    }
    if (req.url === "/2/1/other") {
      requests.push(req.url);
      return res.writeHead(302, {location: otherOrigin}).end();
    }
    requests.push(req.url);
    // The first link works once. The next expires before the second part starts.
    if (req.url === "/1/0" && requests.length === 1) return res.end(parts[0]);
    if (req.url === "/2/1") return res.end(parts[1]);
    if (req.url === "/2/1/tampered") return res.end("second PART");
    if (req.url === (expireAgain ? "/3/2" : "/2/2")) return res.end(parts[2]);
    res.writeHead(403).end();
  });
  await new Promise(resolve => storage.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => storage.close(resolve)));
  let crossed = false;
  const other = http.createServer((req, res) => { if (req.url === "/other" || req.url.includes("/rentals/")) crossed = true; res.end(parts[1]); });
  await new Promise(resolve => other.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => other.close(resolve)));
  const otherOrigin = `http://127.0.0.1:${other.address().port}/other`;
  const chunk = i => ({
    size: parts[i].length, sha256: createHash("sha256").update(parts[i]).digest("hex"),
    url: `http://127.0.0.1:${storage.address().port}/${revision}/${i}`,
  });
  let setupId, laptop;
  const service = await accountStandIn(t, {
    answer(method, path) {
      if (remote && path === "/v1/subscriptions") return {subscriptions: [{
        id:"sub-1", kind:"sandbox", status:"canceled", billing:"monthly", periodEnd:null,
        sandbox: {id:"sbx_export", name:"Sandbox", plan:"starter", billing:"monthly", state:"ended",
          pendingPlan:null, pendingBilling:null, overCapacity:false, computerKey:null,
          exportUntil:new Date(Date.now()+86400000).toISOString()},
      }]};
    },
    view: () => ({setupId, paid: false, revoke: revoked && revision > 0}),
    manifest() {
      revision++;
      const entries = [
        {name: "home.tar", size: parts[0].length + parts[1].length, chunks: [chunk(0), chunk(1)]},
        {name: "notes.txt", size: parts[2].length, chunks: [chunk(2)]},
      ];
      if (revision > 1) change(entries);
      return {format: "chunks-v1", entries};
    },
  });
  // A member with current plans learns the holder went away from the relay.
  const { computer, leases } = await bench(t, { presenceEvents: remote });
  const a = await computer("A", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const resident = a.start();
  let ask = a.connect(await resident.ready());
  setupId = (await ask("GET", "kuvo/setup")).json.setup;
  const app = { "x-kuvo-from": "mac" };
  const start = await ask("POST", "kuvo/account/signin/start", {email: "test@example.invalid"}, app);
  assert.equal((await ask("POST", "kuvo/account/signin/verify", {challengeId: start.json.challengeId, code: "ABCD1234"}, app)).status, 200);
  const route = "kuvo/account/rentals/sbx_export/export";
  if (remote) {
    const b = await computer("Laptop", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: new URL(otherOrigin).origin }));
    laptop = b;
    const invite = await ask("POST", "kuvo/computers/add/code", {}, app);
    await until(() => leases.leaseFor(setupId), "main lease");
    assert.equal((await b.join(invite.json.code)).code, 0);
    const member = b.connect(await b.start().ready());
    for (const client of [ask, member]) await until(async () => (await client("GET", "kuvo/computers")).json.computers
      .some(row => !row.here && row.reach === "connected" && row.features?.includes("account.plans")), "paired");
    ask = member;
    assert.notEqual((await ask("GET", route + "/file")).status, 200);
    assert.equal(revision, undefined);
  }
  reset();
  const folder = await ask("POST", route, {}, app);
  assert.deepEqual(requests.slice(0, 2), ["/1/0", "/1/1"]);
  assert.equal(folder.status, 200, folder.text);
  assert.equal(fs.readFileSync(path.join(folder.json.path, "home.tar"), "utf8"), parts[0] + parts[1]);
  assert.equal(fs.readFileSync(path.join(folder.json.path, "notes.txt"), "utf8"), parts[2]);
  assert.deepEqual(requests, ["/1/0", "/1/1", "/2/1", "/2/2"]);

  reset(entries => { entries[0].chunks[1].url += "/other"; });
  assert.equal((await ask("POST", route, {}, app)).status, 503);
  assert.equal(crossed, false);
  reset(entries => { entries[0].chunks[1].url += "/redirect?sig=secret"; });
  expireAgain = true;
  const tar = await ask("GET", route + "/file", undefined, app);
  assert.equal(tar.status, 200);
  assert.ok(tar.bytes.includes(parts[0] + parts[1]) && tar.bytes.includes(parts[2]));
  assert.deepEqual(requests, ["/1/0", "/1/1", "/2/1/redirect?sig=secret", "/2/1", "/2/2", "/3/2"]);
  assert.equal((await ask("POST", route + "/saved", {bytes: tar.bytes.length}, app)).json.state, "saved");

  for (const mutate of [
    entries => { entries[0].chunks[0].sha256 = "a".repeat(64); }, // already sent
    entries => { entries[1].name = "other.txt"; },
    entries => { entries[1].size++; entries[1].chunks[0].size++; },
    entries => { entries[1].chunks[0].url = "file:///invalid"; },
  ]) {
    reset(mutate);
    assert.equal((await ask("POST", route, {}, app)).status, 503);
    assert.deepEqual(requests, ["/1/0", "/1/1"]);
  }
  reset(entries => { entries[0].chunks[1].url += "/tampered"; });
  assert.equal((await ask("POST", route, {}, app)).status, 503);
  assert.deepEqual(requests, ["/1/0", "/1/1", "/2/1/tampered"]);
  reset(entries => { entries[0].chunks[1].url += "/denied"; });
  assert.equal((await ask("POST", route, {}, app)).status, 503);
  assert.deepEqual(requests, ["/1/0", "/1/1", "/2/1/denied"]);
  // Provider acceptance is final. Even another explicit attempt must not
  // request the erased rental or renew a download.
  reset();
  revoked = true;
  assert.equal((await ask("POST", route, {}, app)).status, 503);
  assert.equal(revision, 1);
  const views = () => service.requests.filter(r => r.route === "GET /v1/rentals/sbx_export").length;
  const before = views();
  assert.equal((await ask("POST", route, {}, app)).status, remote ? 503 : 409);
  assert.equal(views(), before);
  assert.equal(fs.readdirSync(path.dirname(folder.json.path)).length, 1);
  if (remote) {
    assert.ok(folder.json.path.startsWith(laptop.home + path.sep));
    assert.equal(fs.existsSync(path.join(a.home, "exports")), false);
    const card = async () => (await ask("GET", "kuvo/computers")).json.computers.find(row => row.sandbox?.id === "sbx_export")?.sandbox.banner;
    await until(async () => (await card())?.exportLabel === "Export Data", "member offers local export");
    await resident.stop();
    await until(async () => (await card())?.exportNote?.includes("turn on A"), "offline holder named");
    assert.equal((await card()).exportLabel, undefined);
  }
});

test("an ended sandbox keeps its name and only its plan while its files are saved", { timeout: 60000 }, async t => {
  const service = await accountStandIn(t);
  const { computer, leases } = await bench(t, { agents: true });
  const config = () => ({ KUVO_TEST_ACCOUNT_URL: service.url });
  const a = await computer("Main", undefined, config);
  const b = await computer("Sandbox 2", undefined, config);
  const app = { "x-kuvo-from": "mac" };
  const ask = a.connect(await a.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, app);
  await until(() => leases.leaseFor(setup.setup), "main lease");
  assert.equal((await b.join(invite.json.code)).code, 0);
  // Seven bots live on the sandbox, the later ones used last.
  const look = { color: "sky", shape: "gem", face: "wink" };
  const names = ["Ada", "Iris", "Milo", "Otto", "Scout", "Wren", "Juno"];
  for (const [at, name] of names.entries()) {
    const id = `bot_asleep${at}`, folder = path.join(b.home, "bots", id);
    b.agents.seed(`ses_Asleep${at}`, { title: name, directory: folder, created: 1000 + at, updated: 1000 + at });
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Read notes", look, created: "2026-10-01T09:00:00Z", updated: "2026-10-01T09:00:00Z" }));
    fs.writeFileSync(path.join(folder, "session"), `ses_Asleep${at}`);
  }
  const sandboxBox = b.start();
  const guest = b.connect(await sandboxBox.ready());
  const key = (await guest("GET", "kuvo/setup")).json.you.key;
  await until(async () => (await ask("GET", "kuvo/bots")).json?.elsewhere?.filter(row => row.box === key).length === names.length, "Main heard of its bots", 30000);
  const start = await ask("POST", "kuvo/account/signin/start", {email: "test@example.invalid"}, app);
  assert.equal((await ask("POST", "kuvo/account/signin/verify", {challengeId: start.json.challengeId, code: "ABCD1234"}, app)).status, 200);
  const hold = await ask("POST", "kuvo/account/holds", {plan:"starter", billing:"monthly"}, app);
  service.pay(hold.json.id);
  service.ready(key);
  const row = async () => (await ask("GET", "kuvo/computers")).json.computers.find(r => r.key === key);
  await until(async () => (await row())?.sandbox?.state === "ready", "sandbox joined");
  // It stops with its plan: from here on nothing can be asked of it.
  await sandboxBox.stop();
  // One is deleted while the sandbox can't hear of it: it isn't counted any more.
  const deleted = await ask("DELETE", "kuvo/bots/bot_asleep0", undefined, app);
  assert.ok(deleted.status < 300, deleted.text);
  for (const saving of [true, false]) {
    service.endRental(saving ? {savingFiles:true, exportUntil:null} : {savingFiles:false, exportUntil:new Date(Date.now()+86400000).toISOString()});
    await ask("GET", "kuvo/account/subscriptions", undefined, app);
    await until(async () => {
      const sandbox = (await row())?.sandbox;
      return saving ? sandbox?.state !== "ready" : !!sandbox?.exportUntil;
    }, "new subscription reading");
    const current = await row();
    assert.equal(current.name, "Sandbox 2");
    assert.equal(current.sandbox?.state, "ended");
    assert.equal(current.sandbox.planOnly, true);
    assert.deepEqual(current.actions, []);
    if (saving) {
      assert.match(current.sandbox.line.words, /Saving its files/);
      assert.equal(current.sandbox.banner.exportLabel, undefined);
      assert.equal(current.sandbox.banner.page.export.ready, false);
    } else {
      assert.equal(current.sandbox.banner.exportLabel, "Export Data");
      assert.equal(current.sandbox.banner.page.export.ready, true);
      // Its page has the bots it last told of, though it's gone: the one used last first, and all counted.
      const page = current.sandbox.banner.page;
      assert.equal(page.title, "Juno, Wren, Scout and 3 more are asleep");
      assert.deepEqual([page.bots.map(bot => bot.name), page.botCount], [["Juno", "Wren", "Scout", "Otto", "Milo"], 6]);
      assert.deepEqual(page.bots[0].look, look);
      assert.deepEqual(service.requests.filter(request => /\/wake/.test(request.route)), [], "nothing is woken");
      const paid = (await ask("GET", "kuvo/account/subscriptions", undefined, app)).json.subscriptions[0].sandbox.paid;
      assert.match(paid.words, /^Ended\. Kept until /);
    }
  }
});

test("one setup account buys, changes and cancels sandboxes and a licence", { timeout: 90000 }, async t => {
  const service = await accountStandIn(t);
  const { computer, leases } = await bench(t, { handover: true });
  // Run the five-minute credential check faster for renewals made outside Kuvo.
  const config = () => ({ KUVO_TEST_ACCOUNT_URL: service.url, KUVO_TEST_ACCOUNT_SPEED: "120" });
  const a = await computer("A", undefined, config);
  const b = await computer("B", undefined, config);
  const resident = a.start();
  let ask = a.connect(await resident.ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "main lease");
  assert.equal((await b.join(invite.json.code)).code, 0);
  const bRecord = await b.start().ready();
  const other = b.connect(bRecord);
  const bKey = (await other("GET", "kuvo/setup")).json.you.key;
  for (const [client, key] of [[ask,bKey],[other,setup.you.key]]) await until(async () => (await client("GET", "kuvo/computers")).json.computers.some(row => row.key === key && row.reach === "connected" && row.features?.includes("account.plans")), "peer connected with account support");
  const call = async (client, method, path, body, status = 200) => {
    const res = await client(method, "kuvo/account/" + path, body, { "x-kuvo-from": "mac" });
    assert.equal(res.status, status, res.text);
    assert.ok(!res.text.includes("fixture-token"));
    return res.json;
  };
  const prices = await call(other, "GET", "availability");
  const medium = prices.plans.find(plan => plan.id === "pro");
  assert.deepEqual(medium.shown.monthly.buy.slice(0, 2), ["Add", "Add 2 · $98/mo"]);
  assert.equal(prices.plans[0].monthlyCents, 1900);
  assert.equal(prices.plans[0].cpus, 2);
  assert.equal(prices.sales, "open");
  // (A service from before launch prices went still marks them: they go no further.)
  assert.ok(!JSON.stringify(prices).includes("launchPrice"));
  const challenge = await call(other, "POST", "signin/start", { email: "test@example.invalid" }, 202);
  assert.equal((await call(other, "POST", "signin/verify", { challengeId: challenge.challengeId, code: "WRONG123" }, 400)).attemptsLeft, 2);
  await call(other, "POST", "signin/verify", { challengeId: challenge.challengeId, code: "ABCD1234" });
  assert.equal((await call(ask, "GET", "me")).account.email, "test@example.invalid");
  assert.equal((await call(other, "GET", "me")).account.email, "test@example.invalid");
  // Account sign-in survives a resident restart; the setup member has no separate service session.
  await resident.stop();
  ask = a.connect(await a.start().ready());
  assert.equal((await call(ask, "GET", "me")).account.email, "test@example.invalid");
  await until(async () => (await other("GET", "kuvo/computers")).json?.computers.some(row => row.key === setup.you.key && row.reach === "connected"), "main reconnected");
  const license = await call(ask, "POST", "licence/checkout", { billing: "monthly" }, 201);
  assert.equal(license.checkoutUrl, "https://checkout.creem.io/" + license.requestId);
  service.pay(license.requestId);
  // A first purchase may be asked how they heard about Kuvo. The answer goes on by itself, once,
  // through the computer that holds the account.
  const paid = await call(other, "GET", "holds/" + license.requestId);
  assert.equal(paid.state, "paid");
  assert.equal(paid.askHeard, true);
  await call(other, "POST", "holds/" + license.requestId + "/heard", { answer: "other", words: "A podcast" }, 204);
  await until(() => service.heard.length === 1, "the answer arrives");
  assert.deepEqual(service.heard, [{ id: license.requestId, answer: "other", words: "A podcast", bytes: 38 }]);
  await call(other, "POST", "holds/" + license.requestId + "/heard", { words: "no answer" }, 400);
  assert.equal((await call(other, "GET", "licence")).via, "subscription");
  const hold = await call(other, "POST", "holds", { plan: "pro", billing: "monthly" }, 201);
  assert.equal(hold.checkoutUrl, "https://checkout.creem.io/" + hold.id);
  // While it waits to be paid, asking after it reads nothing else from the service.
  await sleep(1500);
  const before = service.reads;
  for (let i = 0; i < 3; i++) {
    assert.equal((await call(ask, "GET", "holds/" + hold.id)).state, "pending");
    await sleep(1100);
  }
  assert.equal(service.reads, before);
  service.pay(hold.id);
  assert.deepEqual(await call(ask, "GET", "holds/" + hold.id).then(({ state, askHeard }) => [state, askHeard]), ["paid", undefined], "the second one isn't asked about");
  const computers = async client => (await client("GET", "kuvo/computers")).json.computers;
  const sandbox = async client => (await computers(client)).find(row => row.sandbox?.id === "sandbox-1");
  await until(async () => (await sandbox(ask))?.sandbox.state === "starting", "main sees getting ready");
  await until(async () => (await sandbox(other))?.sandbox.state === "starting", "member sees getting ready");
  // B goes on to rent again and become main. Give the sandbox its own computer.
  const guest = await computer("Guest", undefined, config);
  const code = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  assert.equal((await guest.join(code.json.code)).code, 0);
  const rented = guest.connect(await guest.start().ready());
  const guestKey = (await rented("GET", "kuvo/setup")).json.you.key;
  const events = await openLine(bRecord, "", "kuvo/computers/events", {}, 30000);
  const frames = events.frames();
  try {
    const first = (await frames.next()).value;
    assert.deepEqual(first.setupUpdate.behindReasons, {});
    assert.equal(first.computers.find(row => row.sandbox?.id === "sandbox-1").sandbox.state, "starting");
    service.ready(guestKey);
    await until(async () => (await sandbox(other))?.sandbox.state === "ready", "member sees ready");
    let event;
    do { event = await frames.next(); assert.equal(event.done, false); }
    while (!event.value.computers.some(row => row.sandbox?.id === "sandbox-1" && row.sandbox.state === "ready"));
  } finally { events.close(); }
  assert.equal((await sandbox(other)).key, guestKey);
  await until(async () => (await sandbox(ask))?.key === guestKey && (await sandbox(ask)).reach === "connected", "main merges paired sandbox");
  assert.equal((await computers(ask)).filter(row => row.key === guestKey).length, 1);
  const denied = await call(rented, "POST", "holds", { plan: "starter", billing: "monthly" }, 409);
  assert.equal(denied.reason, "rent_elsewhere");
  assert.equal((await sandbox(ask)).systemType, process.platform === "darwin" ? "mac" : process.platform === "win32" ? "windows" : "linux");
  const overview = (await ask("GET", "kuvo/computers")).json;
  assert.equal(overview.mainComputer, setup.you.key);
  assert.deepEqual(overview.setupUpdate.away, []);
  assert.deepEqual(overview.setupUpdate.behind, []);
  assert.ok(!(await sandbox(ask)).actions.some(action => action.id === "remove"));
  service.unavailable(true);
  service.setSleeping(true); // A changed revision requires the unavailable list.
  const reads = service.reads;
  await call(other, "GET", "subscriptions", undefined, 503);
  assert.equal(service.reads, reads + 1, "opening Plans checks with the service");
  assert.equal((await sandbox(other)).sandbox.state, "ready", "last paid row is not lost during an account outage");
  service.unavailable(false);
  assert.equal((await call(ask, "GET", "licence")).via, "plan");
  const all = await call(other, "GET", "subscriptions");
  assert.equal(all.subscriptions.find(s => s.kind === "licence").status, "canceled");
  const sub = all.subscriptions.find(s => s.kind === "sandbox");
  assert.equal(sub.sandbox.name, (await sandbox(other)).name);
  assert.equal((await call(ask, "GET", "subscriptions")).subscriptions.find(s => s.id === sub.id).sandbox.name,
    (await sandbox(ask)).name);
  const upgraded = await call(other, "POST", "subscriptions/" + sub.id + "/change", { plan: "max", billing: "monthly" });
  assert.deepEqual([upgraded.sandbox.plan, upgraded.sandbox.billing, upgraded.sandbox.pendingPlan, upgraded.sandbox.pendingBilling], ["max", "monthly", null, null]);
  await until(async () => (await sandbox(ask))?.sandbox.plan === "max", "main sees plan change");
  const periodOnly = await call(other, "POST", "subscriptions/" + sub.id + "/change", {plan:"max",billing:"yearly"});
  assert.deepEqual([periodOnly.sandbox.plan, periodOnly.sandbox.billing, periodOnly.sandbox.pendingPlan, periodOnly.sandbox.pendingBilling], ["max", "monthly", "max", "yearly"]);
  // The change response is authoritative even if subsequent list reads fail.
  // Keep the already-known rental on both the owner and the calling member.
  for (const client of [ask, other]) {
    await until(async () => {
      const row = (await sandbox(client))?.sandbox;
      return row?.plan === "max" && row.billing === "monthly" && row.pendingPlan === "max" && row.pendingBilling === "yearly";
    }, "both computers see the period-only schedule");
  }
  service.unavailable(true);
  const atRenewal = await call(other, "POST", "subscriptions/" + sub.id + "/change", {plan:"pro",billing:"yearly"});
  assert.equal(atRenewal.sandbox.plan, "max");
  assert.equal(atRenewal.sandbox.pendingPlan, "pro");
  assert.equal(atRenewal.sandbox.pendingBilling, "yearly");
  for (const client of [ask, other]) {
    const rental = (await sandbox(client)).sandbox;
    assert.deepEqual([rental.plan, rental.pendingPlan, rental.pendingBilling], ["max", "pro", "yearly"],
      "the Computers row keeps the accepted schedule even when subscription reads fail");
  }
  service.unavailable(false);
  for (const client of [ask, other]) {
    const listed = (await call(client, "GET", "subscriptions")).subscriptions.find(s => s.id === sub.id);
    assert.deepEqual([listed.sandbox.plan, listed.sandbox.pendingPlan, listed.sandbox.pendingBilling], ["max", "pro", "yearly"]);
  }
  service.renew();
  await until(async () => {
    const rental = (await sandbox(other))?.sandbox;
    return rental?.plan === "pro" && rental.billing === "yearly" && rental.pendingPlan === null && rental.pendingBilling === null;
  }, "the scheduled plan takes effect at renewal");
  service.renewalFailed();
  await until(async () => (await sandbox(ask))?.sandbox.state === "renewal_failed", "main sees renewal failed");
  service.pause();
  await until(async () => (await sandbox(ask))?.sandbox.state === "paused", "main sees paused");
  await call(ask, "POST", "subscriptions/" + sub.id + "/cancel", {});
  assert.equal((await call(other, "GET", "subscriptions")).subscriptions.find(s => s.id === sub.id).status, "scheduled_cancel");
  const pending = await call(ask, "POST", "holds", { plan: "starter", billing: "monthly" }, 201);
  await call(ask, "DELETE", "holds/" + pending.id, undefined, 204);
  assert.equal((await call(ask, "GET", "holds/" + pending.id)).state, "cancelled");
  const declined = await call(ask, "POST", "holds", { plan: "starter", billing: "monthly" }, 201);
  service.decline(declined.id);
  assert.equal((await call(ask, "GET", "holds/" + declined.id)).state, "declined");
  const second = await call(ask, "POST", "holds", { plan: "max", billing: "yearly" }, 201);
  service.pay(second.id);
  await until(async () => (await computers(other)).filter(row => row.sandbox).length === 2, "both sandboxes appear");
  service.soldOut();
  assert.equal((await call(ask, "GET", "availability")).plans[0].available, false);
  assert.equal((await call(other, "POST", "holds", { plan: "starter", billing: "monthly" }, 409)).reason, "sold_out");
  await call(other, "POST", "waitlist", { plan: "starter" }, 202);
  assert.equal(service.waitlisted, true);
  await call(other, "DELETE", "waitlist", undefined, 204);
  assert.equal(service.waitlisted, false);
  // Sales paused: the box says so, and refuses the licence as it does a plan; the waitlist stays.
  service.pauseSales(true);
  const paused = await call(other, "GET", "availability");
  assert.equal(paused.sales, "paused");
  assert.ok(paused.plans.every(plan => !plan.available));
  for (const [route, body] of [["licence/checkout", { billing: "monthly" }], ["holds", { plan: "starter", billing: "monthly" }]]) {
    const refused = await call(other, "POST", route, body, 409);
    assert.equal(refused.reason, "sales_paused");
    assert.match(refused.message, /on sale/);
  }
  await call(other, "POST", "waitlist", { plan: "starter" }, 202);
  assert.equal(service.waitlisted, true);
  await call(other, "DELETE", "waitlist", undefined, 204);
  service.pauseSales(false);
  assert.equal((await call(ask, "POST", "billing/portal")).url, "https://creem.io/my-orders/login/fixture");
  const current = (await ask("GET", "kuvo/setup")).json;
  await until(() => readSetup(path.join(b.home,"run","link.json")).leadership?.[current.epoch], "new main knows the leadership certificate");
  const moved = await ask("POST", "kuvo/setup/handover", { primary: bKey, epoch: current.epoch }, { "x-kuvo-from": "mac" }, 30000);
  assert.equal(moved.status, 202, moved.text);
  for (const client of [ask, other]) await until(async () => (await client("GET", "kuvo/setup")).json?.primary?.key === bKey, "main changed");
  await until(async () => (await other("GET", "kuvo/account/me", undefined, { "x-kuvo-from": "mac" })).json?.account?.email === "test@example.invalid", "new main keeps the account");
  const sessions = await call(other, "GET", "sessions");
  await call(other, "DELETE", "sessions/" + sessions.sessions[0].id, undefined, 204);
  assert.equal((await call(ask, "GET", "me")).account, null);
  assert.equal((await call(ask, "POST", "waitlist", { plan: "starter", email:"waitlist@example.invalid", turnstileToken:"fixture-human" }, 202)).joined, true);
  assert.equal(service.signIns, 1);
});

test("one of several sandboxes bought together is cancelled alone, and the others go on", { timeout: 60000 }, async t => {
  const service = await accountStandIn(t);
  const { computer } = await bench(t);
  const a = await computer("A", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const ask = a.connect(await a.start().ready());
  const call = async (method, path, body, status = 200) => {
    const res = await ask(method, "kuvo/account/" + path, body, { "x-kuvo-from": "mac" });
    assert.equal(res.status, status, res.text);
    return res.json;
  };
  await call("GET", "availability");
  const challenge = await call("POST", "signin/start", { email: "test@example.invalid" }, 202);
  await call("POST", "signin/verify", { challengeId: challenge.challengeId, code: "ABCD1234" });
  const hold = await call("POST", "holds", { plan: "pro", billing: "monthly", count: 3 }, 201);
  // Asked too often, the app hears when to ask again.
  service.tooOften(true);
  assert.equal((await call("GET", "holds/" + hold.id, undefined, 429)).retryAfterSeconds, 60);
  service.tooOften(false);
  service.pay(hold.id);
  const rented = async () => (await ask("GET", "kuvo/computers")).json.computers.map(row => row.sandbox).filter(Boolean).sort((a, b) => a.id < b.id ? -1 : 1);
  await until(async () => (await rented()).length === 3, "the three are listed");
  assert.deepEqual((await rented()).map(one => one.cancel.only), [true, true, true]);
  assert.match((await rented())[1].cancel.message, /The 2 other sandboxes billed with it go on\.$/);
  const [sub] = (await call("GET", "subscriptions")).subscriptions;
  assert.equal(sub.changes.max, "sold_out");
  // An app that can't say which one is told so, and nothing is cancelled.
  assert.equal((await call("POST", "subscriptions/" + sub.id + "/cancel", {}, 409)).reason, "several_sandboxes");
  // The answer is enough, even if the list can't be read after it.
  service.unavailable(true);
  const answer = await call("POST", "subscriptions/" + sub.id + "/sandboxes/sandbox-1/cancel", {});
  assert.deepEqual([answer.sandbox.id, ...answer.sandboxes.map(one => /isn’t renewed/.test(one.paid.words))], ["sandbox-2", true, false, false]);
  const [ends, ...others] = await rented();
  assert.match(ends.planLine.words, /^Works until .*, and isn’t renewed/);
  assert.equal(ends.cancel, undefined);
  for (const one of others) {
    assert.match(one.planLine.words, /^Renews /);
    assert.match(one.cancel.message, /The other sandbox billed with it goes on\.$/);
  }
  // The last one takes its subscription along.
  await call("POST", "subscriptions/" + sub.id + "/sandboxes/sandbox-2/cancel", {});
  // (Asked of the subscription, as an older app would for one cancelled already, it isn't.)
  const [, , last] = await rented();
  assert.ok(last.cancel.only && /are deleted\.$/.test(last.cancel.message));
  assert.equal((await call("POST", "subscriptions/" + sub.id + "/cancel", {}, 409)).reason, "several_sandboxes");
  assert.equal((await call("POST", "subscriptions/" + sub.id + "/sandboxes/sandbox-3/cancel", {})).status, "scheduled_cancel");
  assert.deepEqual((await rented()).map(one => one.cancel), [undefined, undefined, undefined]);
});

test("a field the account service adds later is dropped, and the ones the box knows still work", { timeout: 60000 }, async t => {
  const service = await accountStandIn(t);
  const { computer } = await bench(t);
  const a = await computer("A", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const ask = a.connect(await a.start().ready());
  service.extraFields(true);
  const call = async (method, path, body, status = 200) => {
    const res = await ask(method, "kuvo/account/" + path, body, { "x-kuvo-from": "mac" });
    assert.equal(res.status, status, res.text);
    assert.ok(!res.text.includes("addedLater"), res.text);
    return res.json;
  };
  const prices = await call("GET", "availability");
  assert.deepEqual([prices.sales, prices.plans[1].id, prices.plans[1].monthlyCents, prices.plans[1].cpus, prices.licence.yearlyCents], ["open", "pro", 4900, 4, 12000]);
  const challenge = await call("POST", "signin/start", { email: "test@example.invalid" }, 202);
  assert.equal((await call("POST", "signin/verify", { challengeId: challenge.challengeId, code: "ABCD1234" })).account.email, "test@example.invalid");
  assert.equal((await call("GET", "me")).sessionId, "session-1");
  assert.equal((await call("GET", "sessions")).sessions[0].current, true);
  const hold = await call("POST", "holds", { plan: "pro", billing: "monthly" }, 201);
  assert.equal(hold.plan, "pro");
  service.pay(hold.id);
  assert.equal((await call("GET", "holds/" + hold.id)).state, "paid");
  const sub = (await call("GET", "subscriptions")).subscriptions[0];
  assert.deepEqual([sub.kind, sub.sandbox.plan, sub.sandbox.region], ["sandbox", "pro", "test-region"]);
  await until(async () => (await ask("GET", "kuvo/computers")).json.computers.some(row => row.sandbox?.id === "sandbox-1"), "the rented computer is listed");
  assert.equal((await call("POST", "subscriptions/" + sub.id + "/change", { plan: "max", billing: "monthly" })).sandbox.plan, "max");
  assert.equal((await call("GET", "licence")).via, "plan");
  assert.equal((await call("POST", "waitlist", { plan: "starter" }, 202)).joined, true);
  // A field the box needs is still required.
  service.omit("monthlyCents", true);
  assert.equal((await call("GET", "availability", undefined, 503)).reason, "account_unavailable");
});

test("a plan or a sandbox state the account service adds later is left out or shows as getting ready", { timeout: 60000 }, async t => {
  const service = await accountStandIn(t);
  const { computer } = await bench(t);
  const a = await computer("A", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const ask = a.connect(await a.start().ready());
  const call = async (method, path, body, status = 200) => {
    const res = await ask(method, "kuvo/account/" + path, body, { "x-kuvo-from": "mac" });
    assert.equal(res.status, status, res.text);
    return res.json;
  };
  service.newerPlan(true);
  const prices = await call("GET", "availability");
  assert.deepEqual(prices.plans.map(plan => plan.id), ["starter", "pro", "max"]);
  assert.equal(prices.plans[1].monthlyCents, 4900);
  // A plan missing a field the box needs is a broken answer: refused whole, never shown shorter.
  service.omit("includesLicence", true);
  assert.equal((await call("GET", "availability", undefined, 503)).reason, "account_unavailable");
  service.omit("includesLicence", false);

  const challenge = await call("POST", "signin/start", { email: "test@example.invalid" }, 202);
  await call("POST", "signin/verify", { challengeId: challenge.challengeId, code: "ABCD1234" });
  const hold = await call("POST", "holds", { plan: "pro", billing: "monthly" }, 201);
  service.pay(hold.id);
  service.ready();
  const listed = async () => (await ask("GET", "kuvo/computers")).json.computers.find(row => row.sandbox?.id === "sandbox-1")?.sandbox;
  await until(async () => (await listed())?.state === "ready", "the rented computer is ready");
  service.migrating();
  const sub = (await call("GET", "subscriptions")).subscriptions[0];
  assert.deepEqual([sub.sandbox.plan, sub.sandbox.state], ["pro", "starting"]);
  await until(async () => (await listed())?.state === "starting", "the list refreshes, the sandbox getting ready");
  assert.equal((await call("POST", "subscriptions/" + sub.id + "/change", { plan: "max", billing: "monthly" })).sandbox.state, "starting");
});

test("an older main uses one capable member, then takes over the same account on update", {
  timeout: 90000,
  skip: !process.env.KUVO_TEST_OLDER_ACCOUNT_BOX,
}, async t => {
  const service = await accountStandIn(t);
  const { computer, leases } = await bench(t);
  const config = () => ({ KUVO_TEST_ACCOUNT_URL: service.url });
  const old = boxBinary(process.env.KUVO_TEST_OLDER_ACCOUNT_BOX);
  const a = await computer("Old main", old, config);
  const b = await computer("Updated member", undefined, config);
  const oldResident = a.start();
  const ask = a.connect(await oldResident.ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "main lease");
  assert.equal((await b.join(invite.json.code)).code, 0);
  const member = b.connect(await b.start().ready());
  await until(async () => (await member("GET", "kuvo/computers")).json?.computers.some(row => row.key === setup.you.key && row.reach === "connected" && row.features && !row.features.includes("account.plans")), "member knows older main");
  const app = {"x-kuvo-from":"mac"};
  const challenge = await member("POST", "kuvo/account/signin/start", {email:"test@example.invalid"}, app);
  assert.equal(challenge.status, 202, challenge.text);
  const verified = await member("POST", "kuvo/account/signin/verify", {challengeId:challenge.json.challengeId,code:"ABCD1234"}, app);
  assert.equal(verified.status, 200, verified.text);
  assert.equal((await member("GET", "kuvo/account/me", undefined, app)).json.account.email,"test@example.invalid");
  await oldResident.stop();
  const upgraded = a.connect(await a.start(boxBinary()).ready());
  await until(async () => (await upgraded("GET", "kuvo/account/me", undefined, app)).json?.account?.email === "test@example.invalid", "updated main receives account", 30000);
  assert.equal((await member("GET", "kuvo/account/me", undefined, app)).json.account.email,"test@example.invalid");
  assert.equal(service.signIns, 1);
});

// The service runs on loopback with a scratch SQLite database and a test mailbox.
describe("account holder recovery", () => {
  useService({}, false, false);
  const app = { "x-kuvo-from": "mac" };
  const config = () => ({ KUVO_TEST_ACCOUNT_URL: serviceBase() });
  const sessionFiles = computer => {
    const dir = path.join(computer.home, "run", "account");
    return fs.existsSync(dir) ? fs.readdirSync(dir).filter(name => /^[\w-]{43}\.json$/.test(name))
      .map(name => path.join(dir, name)) : [];
  };
  const session = computer => JSON.parse(fs.readFileSync(sessionFiles(computer)[0]));

  for (const takeover of [false, true]) test(`an away holder follows its replacement on return (takeover: ${takeover})`, { timeout: 90000 }, async t => {
    const { computer, leases } = await bench(t, { handover: true });
    const a = await computer("Mac", undefined, config);
    const b = await computer("Laptop", undefined, config);
    const first = a.start();
    const mac = a.connect(await first.ready());
    const setup = (await mac("GET", "kuvo/setup")).json;
    const invite = await mac("POST", "kuvo/computers/add/code", {}, app);
    await until(() => leases.leaseFor(setup.setup), "lease");
    assert.equal((await b.join(invite.json.code)).code, 0);
    const laptop = b.connect(await b.start().ready());
    const ready = async client => (await client("GET", "kuvo/computers")).json.computers.some(row => !row.here && row.reach === "connected" && row.features?.includes("account.plans"));
    await until(async () => await ready(mac) && await ready(laptop), "paired");
    const signIn = async (client, beforeVerify) => {
      const email = "ada@example.com";
      const start = await client("POST", "kuvo/account/signin/start", { email }, app);
      assert.equal(start.status, 202, start.text);
      const body = { challengeId: start.json.challengeId, code: mail.codeFor(email) };
      if (beforeVerify) await beforeVerify(body);
      const verified = await client("POST", "kuvo/account/signin/verify", body, app);
      assert.equal(verified.status, 200, verified.text);
      assert.equal(verified.json.token, undefined);
      return verified.json;
    };
    const me = client => client("GET", "kuvo/account/me", undefined, app);
    const original = await signIn(mac);
    assert.equal((await me(laptop)).json.sessionId, original.sessionId);
    const old = session(a);
    await first.stop();
    if (takeover) {
      const key = (await laptop("GET", "kuvo/setup")).json.you.key;
      leases.advance(125000);
      for (const device of [a, b]) fs.writeFileSync(path.join(device.home, "run/test-setup-clock.json"), JSON.stringify({ offset: 125000 }));
      await until(() => leases.leaseFor(setup.setup).holder === key, "Laptop took over", 30000);
    }
    clock.advance(2 * MINUTE);
    const away = await me(laptop);
    assert.equal(away.json.reason, "holder_away", away.text);
    assert.equal(away.json.action.route, "kuvo/account/signin/start");
    assert.equal((await laptop("GET", "kuvo/account/availability", undefined, app)).status, 200);
    const replacement = await signIn(laptop, async body => {
      // Even a valid challenge cannot be redeemed on a guest. The same
      // challenge still works after restoring the personal computer.
      const marker = path.join(b.home, "run/rental-broker.json");
      fs.writeFileSync(marker, "{}");
      assert.equal((await laptop("POST", "kuvo/account/signin/verify", body, app)).status, 503);
      fs.unlinkSync(marker);
      assert.deepEqual(sessionFiles(b), []);
      assert.equal((await laptop("POST", "kuvo/account/signin/verify", { ...body, code: "00000000" }, app)).status, 400);
      assert.deepEqual(sessionFiles(b), []);
      assert.equal((await serviceCall("GET", "/v1/me", { token: old.token })).json.sessionId, old.sessionId);
    });
    assert.equal(replacement.account.id, original.account.id);
    assert.notEqual(replacement.sessionId, original.sessionId);
    assert.equal((await serviceCall("POST", "/v1/licence/checkout", { token: old.token, body: { billing: "monthly" } })).status, 401);
    assert.equal((await laptop("GET", "kuvo/account/licence", undefined, app)).status, 200);
    const back = a.connect(await a.start().ready());
    // The resident can unlink the retired session between listing it and opening it.
    await until(async () => await ready(back) && sessionFiles(a).length === 0, "returned holder discarded the retired session");
    const current = await me(back);
    assert.equal(current.json.sessionId, replacement.sessionId, current.text);
    assert.equal(session(b).sessionId, replacement.sessionId);
  });
});

describe("private feedback through the local app", () => {
  useService({ MAILER: "resend", RESEND_API_KEY: "test", FEEDBACK_TO: "feedback@example.test" }, false, false);
  test("a draft survives restarts and updates, and goes with the version that runs as it's sent", async t => {
    const { computer } = await bench(t);
    const a = await computer("Feedback", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: serviceBase() }));
    const first = a.start();
    let ask = a.connect(await first.ready());
    const request = async (body) => {
      const res = await ask(body ? "POST" : "GET", "kuvo/feedback", body, { "x-kuvo-from": "mac" });
      assert.equal(res.status, 200, res.text);
      return res.json;
    };
    const draft = { message: "0123456789" };
    assert.equal((await request({ send: true, draft: { message: "too short" } })).state, "invalid");
    assert.equal((await request({ send: false, draft })).state, "saved");
    await first.stop();
    const second = a.start();
    ask = a.connect(await second.ready());
    const saved = await request();
    assert.deepEqual(saved.draft, draft);
    assert.equal(mail.sent.length, 0);
    const send = { send: true, draft, attempt: "first" };
    assert.equal((await request(send)).state, "sent");
    assert.equal((await request(send)).state, "sent");
    assert.equal(mail.sent.length, 1);
    assert.equal(mail.sent[0].text, draft.message);
    assert.equal(mail.sent[0].replyTo, undefined);
    assert.deepEqual((await request()).draft, { message: "" });
    // The version that runs as it's sent goes along, not the one it was written with.
    const environment = { os: saved.os, version: saved.version };
    const old = { ...draft, environment: { os: saved.os, version: "0.7.9" } };
    assert.equal((await request({ send: false, draft: old })).state, "saved");
    assert.deepEqual((await request()).draft, { ...draft, environment });
    assert.equal(mail.sent.length, 1);
    assert.equal((await request({ send: true, draft: old })).state, "sent");
    assert.equal(mail.sent[1].text, `${draft.message}\n\nKuvo ${saved.version} · ${saved.os}`);
    // A draft an earlier Kuvo kept, tried once without a clear answer: the same message once more.
    await second.stop();
    const file = path.join(a.home, "run/feedback/local.json"), kept = { ...draft, message: "Kept by an earlier Kuvo" };
    const key = "5".repeat(32), local = { ...JSON.parse(fs.readFileSync(file)), key };
    fs.writeFileSync(file, JSON.stringify({ ...local, draft: { ...kept, environment: old.environment } }));
    ask = a.connect(await a.start().ready());
    assert.equal((await request()).draft.message, kept.message);
    assert.equal((await request({ send: false, draft: { ...kept, environment } })).state, "saved");
    assert.equal(JSON.parse(fs.readFileSync(file)).key, key);
    assert.equal((await request({ send: true, draft: { ...kept, environment } })).state, "sent");
    assert.equal(mail.sent.length, 3);
    const replyEmail = "sam@example.test";
    assert.equal((await request({ send: true, draft: { ...draft, replyEmail, environment } })).state, "sent");
    assert.equal(mail.sent.length, 4);
    assert.equal(mail.sent[3].replyTo, replyEmail);
    assert.ok(mail.sent[3].text.includes(saved.version) && mail.sent[3].text.includes(saved.os));
  });
});

test("an interrupted large rental export leaves no partial folder and retries as one verified archive", { timeout: 90000 }, async t => {
  // A real resident, local account stand-in and loopback storage. Cut a chunk
  // in half after earlier chunks have already reached the client.
  const count = 16, size = 1024 * 1024;
  const part = n => Buffer.alloc(size, 65 + n);
  const hash = data => createHash("sha256").update(data).digest("hex");
  let interrupt = true;
  const reads = [];
  const storage = http.createServer((req, res) => {
    assert.equal(req.headers.authorization, undefined);
    const n = Number(req.url.slice(1));
    reads.push(n);
    if (interrupt && n === 8) {
      res.writeHead(200, { "Content-Length": size });
      return res.write(part(n).subarray(0, size / 2), () => res.destroy());
    }
    res.end(part(n));
  });
  await new Promise(resolve => storage.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => storage.close(resolve)));
  const chunks = Array.from({ length: count }, (_, n) => ({
    size, sha256: hash(part(n)), url: `http://127.0.0.1:${storage.address().port}/${n}`,
  }));
  let setupId;
  const service = await accountStandIn(t, {
    view: () => ({ setupId, paid: false, revoke: false }),
    manifest: () => ({ format: "chunks-v1", entries: [{ name: "disk.bin", size: count * size, chunks }] }),
  });
  const { computer } = await bench(t);
  const owner = await computer("Owner", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const ask = owner.connect(await owner.start().ready());
  setupId = (await ask("GET", "kuvo/setup")).json.setup;
  const app = { "x-kuvo-from": "mac" };
  const start = await ask("POST", "kuvo/account/signin/start", { email: "export@example.invalid" }, app);
  assert.equal((await ask("POST", "kuvo/account/signin/verify", { challengeId: start.json.challengeId, code: "ABCD1234" }, app)).status, 200);
  const route = "kuvo/account/rentals/sbx_export/export";
  assert.equal((await ask("POST", route, {}, app)).status, 503);
  assert.deepEqual(reads, [0,1,2,3,4,5,6,7,8]);
  assert.deepEqual(fs.readdirSync(path.join(owner.home, "exports")), []);
  await assert.rejects(ask("GET", route + "/file", undefined, app));
  assert.equal((await ask("POST", route + "/saved", { bytes: size * 8 }, app)).json.state, "failed");

  interrupt = false;
  reads.length = 0;
  const result = await ask("GET", route + "/file", undefined, app);
  assert.equal(result.status, 200);
  assert.deepEqual(reads, chunks.map((_, i) => i));
  const tar = result.bytes;
  const readmeSize = parseInt(tar.toString("ascii", 124, 136), 8);
  const header = 512 + Math.ceil(readmeSize / 512) * 512;
  assert.equal(tar.toString("ascii", header, header + 8), "disk.bin");
  const data = header + 512;
  assert.equal(tar.length, data + count * size + 1024);
  for (let n = 0; n < count; n++) {
    assert.equal(hash(tar.subarray(data + n * size, data + (n + 1) * size)), chunks[n].sha256);
  }
  assert.deepEqual(tar.subarray(-1024), Buffer.alloc(1024));
  assert.equal((await ask("POST", route + "/saved", { bytes: tar.length }, app)).json.state, "saved");
});
