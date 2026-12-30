// The account service, real SQLite, Creem and Boat HTTP stand-ins, and a simulated guest identity.
// Guest activity and actual peer enrollment/delivery need their own real-box scenarios.
import assert from "node:assert/strict";
import { generateKeyPairSync, createPublicKey, diffieHellman, createHmac, createHash } from "node:crypto";
import { it, mock } from "node:test";
import { CLAIM_LIFE, FAILED_MAKES, SLOW_AFTER } from "../src/rentals.ts";
import { openProviderPause } from "../src/pauses.ts";
import { ADMIN_EMAIL, admin, boat, buy, call, checkAccess, clock, creem, endPeriod, DAY, db, deliver, deps, HOUR, MINUTE, mail, minuteJob, overview, paid, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

it("a paid rental recovers a lost create, sleeps, wakes, refreshes its disk and expires", async t => {
  await setCapacity(4);
  const token = await signIn("renter@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "pro");
  const path = `/v1/rentals/${sandboxId}`;
  const own = (action: string, body?: object) => call("POST", `${path}/${action}`, { token, body });
  const read = async () => (await call("GET", path, { token })).json;
  const guest = generateKeyPairSync("x25519");
  const computerKey = guest.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const subscription = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  assert.equal((await subscription()).state, "starting");
  assert.equal((await own("bind", { setupId: "setup-test" })).status, 200);
  boat().loseCreate = true;
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  const machine = [...boat().machines.values()][0];
  assert.equal(machine.type, "default");
  const claim = machine.env.KUVO_RENTAL_CLAIM;
  const registered = await call("POST", `${path}/claim`, { body: { claim, computerKey } });
  assert.equal(registered.status, 200, registered.text);
  assert.equal((await call("POST", `${path}/claim`, { body: { claim, computerKey } })).status, 200);
  const otherKey = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  assert.equal((await call("POST", `${path}/claim`, { body: { claim, computerKey: otherKey } })).status, 401);
  assert.equal((await own("bind", { setupId: "setup-test", computerKey, invitation: "opaque-encrypted-invitation" })).status, 200);
  const brokerKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(registered.json.brokerKey, "base64url")]), format: "der", type: "spki" });
  const key = diffieHellman({ privateKey: guest.privateKey, publicKey: brokerKey }).toString("hex");
  let nonce = 0;
  let demandRevision = 0;
  const heartbeat = async (drained: boolean, revision = 0, deadline: number | null = null, at = clock.now(), joined = true) => {
    nonce++;
    const proof = createHmac("sha256", key).update(JSON.stringify(["rental-heartbeat-v1", sandboxId, nonce, at, revision, deadline, drained, joined, demandRevision])).digest("hex");
    const answer = await call("POST", `${path}/heartbeat`, { body: { nonce, at, revision, deadline, drained, joined, demandRevision, proof } });
    assert.equal(answer.status, 200, answer.text);
    demandRevision = answer.json.demandRevision;
    return answer.json;
  };
  const log = t.mock.method(console, "error", () => {});
  // Closing new rentals leaves this claimed computer's entire lifecycle intact.
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  const installer = () => heartbeat(false, 0, null, clock.now(), false);
  assert.equal((await installer()).activation, undefined);
  const first = await heartbeat(false);
  await heartbeat(true);
  assert.equal(first.invitation, "opaque-encrypted-invitation");
  assert.equal(first.idleSleepSeconds, 3600, "boat's machines sleep after an idle hour");
  assert.equal((await subscription()).state, "starting");
  // An earlier image can have started just before the provider reports a
  // failure. Only the setup can confirm the existing guest. A heartbeat
  // or the provider changing its mind is insufficient.
  await call("GET",path,{token,headers:{"kuvo-rental-cancel":"setup-test"}});
  machine.state = "error";
  await minuteJob();
  machine.state = "ready";
  machine.ttlSeconds = 60;
  await minuteJob();
  assert.equal((await read()).phase, "checking_join");
  assert.equal((await heartbeat(false)).mayWork, false);
  assert.equal(machine.ttlSeconds, 60);
  assert.equal((await own("joined", { setupId: "setup-test", computerKey, activation: "sealed-receipt" })).status, 200);
  assert.equal((await own("joined", { setupId: "setup-test", computerKey })).status, 200);
  assert.equal((await installer()).activation, "sealed-receipt", "an already installed guest can finish after a lost activation reply");
  const resumed = await heartbeat(false);
  assert.equal(resumed.mayWork, true);
  assert.equal(resumed.activation, undefined, "no extra field in regular heartbeats");
  assert.equal(db().get<{ invitation: string | null }>("SELECT invitation FROM rentals WHERE sandbox_id=?", sandboxId)?.invitation, null);
  await minuteJob();
  assert.equal((await read()).phase, "ready");
  assert.equal((await subscription()).state, "ready");
  assert.equal((await subscription()).computerKey, computerKey);
  assert.equal("lifecycle" in await subscription(), false);
  assert.equal(machine.ttlSeconds, 7200);
  const beforeSkew = demandRevision;
  await heartbeat(true, 0, null, clock.now() - 30_001);
  assert.equal(demandRevision, beforeSkew + 1, "a refused drain reopens the guest");
  clock.advance(5_000);
  await heartbeat(true, 0, null, clock.now() - 30_001);
  demandRevision++;
  await heartbeat(true);
  // A wake received in the middle of the stop must not reopen the still-running guest.
  const stopGate=boat().pauseNextStop();
  await heartbeat(true);
  await heartbeat(true);
  const stopping=minuteJob();await stopGate.received;
  try {
    assert.equal((await own("wake")).status,202);
    assert.equal((await heartbeat(true)).mayWork,false);
    assert.equal((await heartbeat(true)).mayWork,false,"even a new generation is fenced until stop/resume completes");
  } finally { stopGate.release(); await stopping; }
  await minuteJob();
  assert.equal(machine.state,"ready");
  assert.equal((await heartbeat(false)).mayWork,true);
  clock.advance(15 * MINUTE);
  await heartbeat(true);
  await minuteJob();
  await minuteJob();
  assert.equal(machine.state, "archived");
  assert.equal((await read()).phase, "sleeping");
  assert.equal((await subscription()).sleeping, true);
  const relay = { "x-real-ip": "" }; // the relay comes over the private network, not through a proxy
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token, body: { setupId:"setup-test", computerKey }, headers: relay })).status, 401);
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token:"test-wake-secret-0123456789abcdefgh", body: { setupId:"setup-test", computerKey } })).status, 404, "a proxied wake is refused, whatever its key");
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token:"test-wake-secret-0123456789abcdefgh", body: { setupId:"setup-test", computerKey }, headers: relay })).status, 202);
  await minuteJob();
  assert.equal(machine.state, "ready");
  assert.equal((await read()).phase, "starting");
  assert.equal((await subscription()).sleeping, false);
  // A heartbeat created before the wake must not acknowledge its demand generation.
  await heartbeat(true);
  await minuteJob();
  assert.equal(machine.state, "ready");
  await heartbeat(false);
  await minuteJob();
  clock.advance(15 * MINUTE);
  // Deadlines wake a sleeping machine even without a user request.
  await heartbeat(true, 1, clock.now() + 5 * MINUTE);
  await minuteJob();
  await minuteJob();
  assert.equal(machine.state, "archived");
  clock.advance(3 * MINUTE);
  await minuteJob();
  assert.equal(machine.state, "ready");
  // The guest mirrors a cancellation at a higher revision.
  await heartbeat(false, 2, null);
  await heartbeat(false, 2, null); // acknowledge the newly authorized scheduled wake generation
  clock.advance(15 * MINUTE);
  await heartbeat(true, 1);
  await heartbeat(true, 3, clock.now() + 2 * MINUTE);
  await heartbeat(true, 4, null);
  const refused = (reason: string) => [`Rental ${sandboxId} refused drained heartbeat (${reason})`];
  const cleared = [`Rental ${sandboxId} drained heartbeat refusal cleared`];
  assert.deepEqual(log.mock.calls.map(call => call.arguments), [
    refused("membership unconfirmed"), cleared,
    refused("clock skew"), refused("demand revision mismatch"), cleared,
    refused("work not authorized"), cleared,
    refused("demand pending"), cleared,
    refused("stale deadline revision"), refused("deadline due soon"), cleared,
  ]);
  log.mock.restore();
  const beforeStop = demandRevision;
  boat().failNext = { prefix: `/sandboxes/${machine.id}/stop`, status: 403, code: "api_key_action_forbidden" };
  await minuteJob();
  assert.equal(machine.state, "ready");
  assert.equal((await read()).phase, "ready");
  assert.equal((await heartbeat(true, 4, null)).mayWork, true);
  assert.equal(demandRevision, beforeStop + 1);
  await heartbeat(false, 4, null);
  clock.advance(HOUR);
  await heartbeat(true, 4, null);
  boat().failNext = { prefix: `/sandboxes/${machine.id}/stop`, status: 503, code: "service_unavailable" };
  await minuteJob();
  assert.equal((await read()).phase, "stopping");
  assert.equal((await heartbeat(true, 4, null)).mayWork, false, "an uncertain stop stays fenced");
  clock.advance(MINUTE);
  await minuteJob();
  await minuteJob();
  assert.equal(machine.state, "archived");
  clock.advance(7 * DAY);
  await minuteJob();
  assert.equal(machine.state, "ready");
  assert.equal((await heartbeat(false, 4, null)).mayWork,false,"retention-only boot must stay fenced");
  await minuteJob();
  assert.equal(machine.state, "archived");
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  await deliver(endPeriod(subscriptionId));
  assert.equal((await subscription()).savingFiles, true);
  assert.equal((await subscription()).exportUntil, null);
  await minuteJob(); // overdue retention refresh after the clock jump
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await read()).phase, "export");
  assert.equal(mail.to("renter@example.com").filter(m=>m.subject.endsWith("has ended")).length,1);
  assert.equal((await subscription()).savingFiles, undefined);
  const expiry = (await read()).exportUntil;
  assert.equal(expiry, clock.now() + 3 * DAY);
  assert.equal((await own("wake")).status, 409);
  boat().exportChunkOrigins = ["https://wrong.test"];
  assert.notEqual((await call("GET", `${path}/export?format=chunks-v1`, { token })).status,200);
  boat().exportChunkOrigins = [];
  // The export as a box reads it: files, each its chunks in order, naming no provider. A chain of
  // two generations is two archives, base first; boat's inventory (no size, no digest) is left out.
  boat().exportGenerations = 2;
  const exportResult = await call("GET", `${path}/export?format=chunks-v1`, { token });
  assert.equal(exportResult.status, 200, exportResult.text);
  const half = Math.floor(boat().exportBytes.length / 2);
  const digest = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
  const chunks = [boat().exportBytes.subarray(0, half), boat().exportBytes.subarray(half)].map((bytes, index) =>
    ({ size: bytes.length, sha256: digest(bytes), url: `${boat().base}/export-chunks/${index}?sig=fixture` }));
  assert.deepEqual(exportResult.json, { format: "chunks-v1", entries: [
    { name: "generation-000000.tar.zst", size: boat().exportBytes.length, chunks },
    { name: "generation-000001.tar.zst", size: boat().exportBytes.length, chunks },
  ] });
  assert.doesNotMatch(exportResult.text, /boat|snapshot|inventory/i);
  const chunk = await fetch(chunks[0]!.url);
  assert.equal(chunk.status, 200);
  assert.deepEqual(Buffer.from(await chunk.arrayBuffer()), boat().exportBytes.subarray(0,half));
  // The format is always asked for by name: without it, or with another, nothing is answered.
  for (const query of ["", "?format=chunks-v3"]) assert.equal((await call("GET", `${path}/export${query}`, { token })).status, 400);
  // A chain that isn't whole, or a chunk without its digest, exports nothing.
  boat().exportMissingBase = true;
  assert.notEqual((await call("GET", `${path}/export?format=chunks-v1`, { token })).status, 200);
  boat().exportMissingBase = false;
  boat().exportNullDigest = true;
  assert.notEqual((await call("GET", `${path}/export?format=chunks-v1`, { token })).status, 200);
  boat().exportNullDigest = false;
  boat().exportStaleNewest = true;
  assert.notEqual((await call("GET", `${path}/export?format=chunks-v1`, { token })).status, 200, "a chain that ends in another snapshot");
  boat().exportStaleNewest = false;
  boat().exportGenerations = 1;
  const stranger = await signIn("stranger@example.com");
  assert.equal((await call("GET", `${path}/export?format=chunks-v1`, { token: stranger })).status, 404);
  // The window is three days: one more mail on its last day, then it's deleted.
  clock.advance(DAY);
  await minuteJob();
  assert.equal(mail.to("renter@example.com").filter(m=>m.subject.includes("left to export")).length,0);
  clock.advance(DAY);
  await minuteJob();
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal(mail.to("renter@example.com").filter(m=>m.subject.startsWith("1 day left")).length,1);
  assert.equal(mail.to("renter@example.com").filter(m=>m.subject.includes("left to export")).length,1);
  clock.advance(DAY - MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 1, "kept to the last minute of the window");
  clock.advance(DAY + MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal((await read()).phase, "deleted");
  assert.equal((await call("GET", `${path}/export?format=chunks-v1`, { token })).status, 409);
});

it("partial refund preserves time and full refund still allows export", async () => {
  await setCapacity(4);
  const token = await signIn("refund@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  await call("POST", `${path}/bind`, { token, body: { setupId: "setup-refund" } });
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  const partial = creem().refund(subscriptionId, true);
  partial.object.transaction.status = "partially_refunded";
  partial.object.transaction.refunded_amount = 100;
  await deliver(partial);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  await deliver(creem().refund(subscriptionId));
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
});

for (const mode of ["live", "off", null]) it(`the seven-day balance reserve applies with rentals ${mode ?? "unset"}`, async () => {
  await setCapacity(4);
  await buy(await signIn("reserve@example.com"), "starter");
  if (mode === null) db().run("DELETE FROM owner_settings");
  else db().run("UPDATE owner_settings SET new_rentals = ?", mode);
  // A Small costs $3.024 a week. One included hour adds $0.036.
  boat().limits.wallet.balanceDollars = 2.99;
  boat().limits.planIncluded.vmHoursRemaining = 1;
  await minuteJob();
  assert.deepEqual((await overview()).providerPauses, []);
  boat().limits.wallet.balanceDollars = 2.98;
  await minuteJob();
  const pauses = (await overview()).providerPauses;
  assert.equal(pauses.length, 1);
  assert.equal(pauses[0].kind, "balance");
  assert.match(pauses[0].reason, /seven days/);
});

it("provider start limits pause sales but do not delete paid machines", async () => {
  await setCapacity(4);
  const token = await signIn("limit@example.com");
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-limits" } });
  await minuteJob();
  boat().limits.starts.day.used = 180;
  await minuteJob();
  const answer = await call("GET", "/v1/availability");
  assert.ok(answer.json.plans.every((plan: any) => !plan.available));
  assert.equal(boat().machines.size, 1);
});

it("renewal in the export window revives the same disk, not an erased one", async () => {
  await setCapacity(4);
  const token = await signIn("renew@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  await call("POST", `${path}/bind`, { token, body: { setupId: "setup-renew" } });
  await minuteJob();
  await registerMachine(sandboxId);
  const machine = [...boat().machines.values()][0];
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  clock.advance(DAY);
  await deliver(creem().renew(subscriptionId));
  await minuteJob();
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 202);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal([...boat().machines.values()][0].id, machine.id);
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  await deliver(creem().renew(subscriptionId));
  await minuteJob();
  const subs = await call("GET", "/v1/subscriptions", { token });
  assert.equal(subs.json.subscriptions[0].sandbox.state, "ended");
  assert.equal(creem().sub(subscriptionId).status, "canceled");
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 409);
  assert.equal(boat().machines.size, 0);
});

it("a purchase belongs to the setup that took the hold, not the first setup to poll it", async () => {
  await setCapacity(1);
  const token=await signIn("setup@example.com");
  const setupId="set_abcdefghijklmnopqrstuv";
  const hold=await call("POST","/v1/holds",{token,body:{plan:"starter",billing:"monthly",setupId}});
  assert.equal(hold.status,201);
  const {sandboxId}=await paid(token,hold.json);
  await minuteJob();
  assert.equal(boat().machines.size,1);
  const path=`/v1/rentals/${sandboxId}`;
  assert.equal((await call("GET",path,{token})).json.setupId,setupId);
  assert.equal((await call("POST",`${path}/bind`,{token,body:{setupId:"another-setup"}})).status,400);
});

it("a refund during an uncertain create keeps looking for and erases the late-visible machine", async () => {
  await setCapacity(2);
  const token=await signIn("uncertain@example.com");
  const {sandboxId,subscriptionId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-uncertain"}});
  boat().loseCreate=true;boat().hideMachines=true;
  await minuteJob();assert.equal(boat().machines.size,1);
  await deliver(creem().refund(subscriptionId));await minuteJob();
  assert.equal((await call("GET",path,{token})).json.exportUntil,null);
  boat().hideMachines=false;clock.advance(MINUTE);await minuteJob();
  assert.equal(boat().machines.size,1);
  clock.advance(4 * DAY);await minuteJob();
  assert.equal(boat().machines.size,0);
  assert.equal((await call("GET",path,{token})).json.phase,"deleted");
});

it("demand arriving during a retention refresh prevents a second stop",async()=>{
  await setCapacity(2);
  const token=await signIn("refresh-race@example.com");
  const {sandboxId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-refresh"}});
  await minuteJob();const machine=[...boat().machines.values()][0];
  await registerMachine(sandboxId);
  machine.state="archived";await minuteJob();clock.advance(7*DAY);
  const gate=boat().pauseNextResume();const refresh=minuteJob();
  await gate.received;
  try{assert.equal((await call("POST",`${path}/wake`,{token})).status,202);}finally{gate.release();}
  await refresh;await minuteJob();
  assert.equal(machine.state,"ready");
  assert.equal(boat().calls.filter(c=>c.path.endsWith("/stop")).length,0);
});

/** What the service logs to stderr while `work` runs. */
async function logged(work: () => Promise<void>): Promise<string> {
  const lines: string[] = [];
  const error = mock.method(console, "error", (...args: unknown[]) => { lines.push(args.map(String).join(" ")); });
  const warn = mock.method(console, "warn", (...args: unknown[]) => { lines.push(args.map(String).join(" ")); });
  try { await work(); } finally { error.mock.restore(); warn.mock.restore(); }
  return lines.join("\n");
}
const creates = () => boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").length;
const failedMails = () => mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: A sandbox couldn't be made");
async function endPauses() {
  for (const pause of (await overview()).providerPauses.filter((p: any) => p.endedAt === null)) {
    assert.equal((await admin("POST", `/pauses/${pause.id}/end`)).status, 200);
  }
}
/** A bought rental its owner's main computer has bound, so the service may make it. */
async function bound(email: string) {
  const token = await signIn(email);
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: `setup-${sandboxId}` } });
  const sandbox = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  const phase = async () => (await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase;
  return { token, sandboxId, sandbox, phase };
}

it("a create refused for good stops, says why, pauses the provider, tells the admin, and ends the plan with a refund", async () => {
  await setCapacity(2);
  const rental = await bound("no-scope@example.com");
  const secretWords = "This API key cannot change a network policy: that needs network.write.";
  boat().refuseCreates = { status: 403, code: "api_key_action_forbidden", message: secretWords, details: { action: "network.write" } };
  const log = await logged(async () => { await minuteJob(); });
  assert.equal(creates(), 1);
  // The log says boat's status and code (and the action it named), never its words or the key.
  assert.match(log, /403 api_key_action_forbidden action=network\.write/);
  assert.doesNotMatch(log, /cannot change a network policy/);
  assert.doesNotMatch(log, new RegExp(boat().key));
  assert.equal(await rental.phase(), "failed");
  const sandbox = await rental.sandbox();
  assert.equal(sandbox.state, "failed", "its owner sees it couldn't be made, not getting ready");
  assert.equal(sandbox.slow, undefined);
  // The admin hears, boat is paused (nothing more sold there), and the overview says which and why.
  assert.equal(failedMails().length, 1);
  assert.match(failedMails()[0]!.text, new RegExp(`${rental.sandboxId}.*403 api_key_action_forbidden action=network\\.write`));
  assert.match(failedMails()[0]!.text, /restart the service/);
  assert.match(failedMails()[0]!.text, /refunded through Creem, by itself/);
  const seen = await overview();
  assert.deepEqual(seen.providerPauses.filter((p: any) => p.endedAt === null).map((p: any) => [p.provider, p.kind]), [["boat", "refused"]]);
  assert.match(seen.providerPauses[0].reason, /403 api_key_action_forbidden/);
  assert.deepEqual(seen.failedRentals.map((r: any) => [r.sandboxId, r.failure, r.detail]),
    [[rental.sandboxId, "refused", "403 api_key_action_forbidden action=network.write"]]);
  // Paid: its plan ended at once and its payment went back (refunds.test.ts has the rest).
  assert.deepEqual(await rental.sandbox().then((s: any) => [s.state, s.refunded]), ["failed", true]);
  assert.equal((await call("GET", "/v1/availability")).json.plans.every((p: any) => p.available === false), true, "with boat paused, no sandbox is sold");
  // No create every minute: none for an hour, and the admin isn't mailed again.
  for (let i = 0; i < 60; i++) { clock.advance(MINUTE); await minuteJob(); }
  assert.equal(creates(), 1);
  assert.equal(failedMails().length, 1);
  assert.equal((await rental.sandbox()).state, "failed");
  // The key is fixed and the service restarted: a refunded one isn't made (fixed, its owner buys
  // again); a granted one is (refunds.test.ts).
  boat().refuseCreates = null;
  await restart();
  await minuteJob();
  assert.equal(creates(), 1);
  assert.equal((await rental.sandbox()).state, "failed");
  assert.deepEqual((await overview()).failedRentals, [], "refunded and ended: nothing left to do");
  // The pause stays until the admin ends it, as every provider pause does.
  await endPauses();
  assert.equal((await call("GET", "/v1/availability")).json.plans.some((p: any) => p.available === true), true);
});

it("each kind of create refusal: lasting ones stop, passing ones keep their backoff", async () => {
  await setCapacity(20);
  const lasting = [
    { status: 403, code: "api_key_sandbox_forbidden" },
    { status: 403, code: "trial_machine_class_not_allowed" },
    { status: 400, code: "snapshot_not_found" }, // say, BOAT_TEMPLATE names nothing yet
    { status: 400, code: "invalid_request" },
    { status: 422, code: "validation_failed" },
  ];
  const passing = [
    { status: 429, code: "rate_limited", retryAfter: 17 },
    { status: 400, code: "limit_reached" },
    { status: 403, code: "no_ready_machine" },
    { status: 402, code: "billing_required" },
    { status: 503, code: "service_unavailable" },
    { status: 500, code: "internal_error" },
  ];
  let n = 0;
  for (const refusal of lasting) {
    const rental = await bound(`lasting-${n++}@example.com`);
    boat().refuseCreates = refusal;
    const before = creates();
    const log = await logged(async () => { await minuteJob(); });
    assert.match(log, new RegExp(`${refusal.status} ${refusal.code}`), `${refusal.code}: logged with its status`);
    assert.equal((await rental.sandbox()).state, "failed", refusal.code);
    clock.advance(HOUR); await minuteJob();
    assert.equal(creates(), before + 1, `${refusal.code}: tried once`);
    assert.equal((await overview()).providerPauses.some((p: any) => p.endedAt === null && p.kind === "refused"), true, `${refusal.code}: boat paused`);
    boat().refuseCreates = null;
    await endPauses();
  }
  assert.equal(failedMails().length, lasting.length, "the admin hears of each");
  for (const refusal of passing) {
    const rental = await bound(`passing-${n++}@example.com`);
    boat().refuseCreates = refusal;
    const before = creates();
    const log = await logged(async () => { await minuteJob(); });
    assert.match(log, new RegExp(`${refusal.status} ${refusal.code}`), `${refusal.code}: logged with its status`);
    assert.equal((await rental.sandbox()).state, "starting", `${refusal.code}: still getting ready`);
    assert.equal(await rental.phase(), "getting_ready");
    // It's tried again once its backoff is over, and made once the refusal clears.
    clock.advance(10 * MINUTE); await minuteJob();
    assert.equal(creates(), before + 2, `${refusal.code}: tried again`);
    boat().refuseCreates = null;
    clock.advance(10 * MINUTE); await minuteJob();
    assert.equal(boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").length, before + 3);
    await registerMachine(rental.sandboxId);
    await endPauses();
  }
  assert.equal(failedMails().length, lasting.length, "a passing refusal tells no one");
  assert.deepEqual(deps().db.all<{ failure_detail: string }>("SELECT failure_detail FROM rentals WHERE failure IS NOT NULL ORDER BY failed_at").map(r => r.failure_detail),
    lasting.map(r => `${r.status} ${r.code}`));
});

it("boat's limits the account key can't read alert the admin, naming the scope, and never stop sales; a pause they opened ends by itself", async () => {
  await setCapacity(4);
  const open = async () => (await overview()).providerPauses.filter((p: any) => p.endedAt === null).map((p: any) => p.kind);
  const onSale = async () => (await call("GET", "/v1/availability")).json.plans.some((p: any) => p.available === true);
  const scopeMails = () => mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: Boat's account key is missing a permission");
  // As in production: a pause opened while the limits couldn't be read, before this (the migration gives it its cause).
  openProviderPause(deps(), "boat", "refused", "Boat limits could not be checked", "limits_unreadable");
  assert.equal(await onSale(), false);
  boat().forbidden.add("/limits"); boat().forbidden.add("/me");
  // At start: each read the account key may not make, named with what it lacks; nothing made to
  // find out. The sandbox key's own refusals there are expected, and say nothing.
  const log = await logged(checkAccess);
  assert.match(log, /boat: BOAT_ACCOUNT_KEY can't read Boat's limits \(GET \/limits answers 403 api_key_action_forbidden\): it needs the permission account\.read/);
  assert.match(log, /boat: BOAT_ACCOUNT_KEY can't read Boat's account \(GET \/me answers 403 api_key_action_forbidden\): it needs the permission account\.read/);
  assert.doesNotMatch(log, /BOAT_API_KEY/);
  assert.equal(boat().calls.some(c => ["/limits", "/me"].includes(c.path) && c.headers.authorization === `Bearer ${boat().key}`), false, "the sandbox key never reads the account");
  assert.equal(boat().calls.some(c => c.method !== "GET"), false);
  assert.equal(scopeMails().length, 1);
  assert.match(scopeMails()[0]!.text, /GET \/me .*account\.read/s);
  assert.match(scopeMails()[0]!.text, /sales go on/);
  // Every minute: an alert, not a pause; the pause it had opened ends, and sales go on.
  await minuteJob();
  assert.deepEqual(await open(), []);
  assert.equal(await onSale(), true);
  const alerts = (await overview()).alerts;
  assert.deepEqual(alerts.map((a: any) => a.kind), ["provider_scope"]);
  assert.match(alerts[0].summary, /Boat's account key is missing a permission/);
  for (let i = 0; i < 60; i++) { clock.advance(MINUTE); await minuteJob(); }
  assert.equal(scopeMails().length, 1, "mailed at most daily while it lasts");
  assert.deepEqual(await open(), []);
  // A rental is still made: the scope only reads limits.
  const rental = await bound("scope@example.com");
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal((await rental.sandbox()).state, "starting");
  // boat can't be asked at all: paused, and once its limits read again, unpaused by itself.
  boat().forbidden.clear();
  boat().failNext = { prefix: "/limits", status: 503, code: "service_unavailable" };
  clock.advance(MINUTE); await minuteJob();
  assert.deepEqual(await open(), ["unreachable"]);
  assert.equal(await onSale(), false);
  clock.advance(MINUTE); await minuteJob();
  assert.deepEqual(await open(), [], "its cause passed");
  assert.equal(await onSale(), true);
  // A pause the admin opened, or one without a cause, still waits for the admin.
  openProviderPause(deps(), "boat", "refused", "Boat refused provisioning");
  clock.advance(MINUTE); await minuteJob();
  assert.deepEqual(await open(), ["refused"]);
});

it("an account key Boat doesn't accept is said to need replacing, never to lack a permission", async () => {
  boat().accountKeyDeleted = true;
  await checkAccess();
  await minuteJob();
  const mails = mail.to(ADMIN_EMAIL);
  assert.deepEqual(mails.map(m => m.subject), ["Kuvo Account: Boat doesn't accept the account key"], "one mail for the start's check and the minute's");
  assert.match(mails[0]!.text, /GET \/limits answers 401 unauthorized.*Set a working Boat key .*BOAT_ACCOUNT_KEY on the server/s);
  assert.doesNotMatch(mails[0]!.text, /missing|can't read/);
  assert.match(mails[0]!.text, /sales go on/);
  // The same key accepted again but short of the permission is another problem, and is mailed as one.
  boat().accountKeyDeleted = false;
  boat().forbidden.add("/limits");
  await minuteJob();
  assert.equal(mail.to(ADMIN_EMAIL).at(-1)!.subject, "Kuvo Account: Boat's account key is missing a permission");
});

it("while paid rentals are off, the account key's trouble is only on the overview, until sales or a rental need it", async () => {
  const sales = (state: string) => db().run("UPDATE owner_settings SET new_rentals = ?", state);
  const count = () => mail.to(ADMIN_EMAIL).length;
  sales("off");
  boat().accountKeyDeleted = true;
  await checkAccess();
  await minuteJob();
  assert.equal(count(), 0);
  assert.deepEqual((await overview()).alerts.map((a: any) => a.summary), ["Boat doesn't accept the account key"]);
  // Turned on: mailed at the next check, not a day later.
  sales("live");
  await minuteJob();
  assert.equal(count(), 1);
  assert.match(mail.to(ADMIN_EMAIL)[0]!.text, /sales go on/);
});

it("while paid rentals are off, a computer still running at Boat keeps the account key's mail, without saying sales go on", async () => {
  await setCapacity(2);
  await bound("still-running@example.com");
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  boat().accountKeyDeleted = true;
  await minuteJob();
  const mails = mail.to(ADMIN_EMAIL);
  assert.deepEqual(mails.map(m => m.subject), ["Kuvo Account: Boat doesn't accept the account key"]);
  assert.match(mails[0]!.text, /New paid rentals are off/);
  assert.doesNotMatch(mails[0]!.text, /sales go on/);
});

it("while paid rentals are off, the sandbox key's trouble is still mailed: grants start with it", async () => {
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  boat().forbidden.add("/sandboxes");
  await checkAccess();
  const mails = mail.to(ADMIN_EMAIL);
  assert.deepEqual(mails.map(m => m.subject), ["Kuvo Account: Boat's sandbox key is missing a permission"]);
  assert.match(mails[0]!.text, /sandbox\.read/);
});

it("a rental getting ready for longer than it ever should says so, until it's ready", async () => {
  await setCapacity(2);
  const rental = await bound("slow@example.com");
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  clock.advance(SLOW_AFTER - MINUTE); await minuteJob();
  assert.equal((await rental.sandbox()).slow, undefined, "a start from the image takes a few minutes");
  clock.advance(2 * MINUTE); await minuteJob();
  const sandbox = await rental.sandbox();
  assert.deepEqual([sandbox.state, sandbox.slow], ["starting", true]);
  // One that couldn't be made isn't slow: it's failed (and, paid, refunded). A restart's retry of a
  // granted one counts from the retry, not the sale (refunds.test.ts).
  boat().refuseCreates = { status: 403, code: "api_key_action_forbidden" };
  const second = await bound("slow-then-failed@example.com");
  await minuteJob();
  assert.equal((await second.sandbox()).state, "failed");
  clock.advance(HOUR);
  assert.equal((await second.sandbox()).slow, undefined, "one that couldn't be made isn't slow: it's failed");
});

it("a machine that fails before joining is made again; a joined one is never replaced", async () => {
  await setCapacity(2);
  const token=await signIn("broken@example.com");
  const {sandboxId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-broken"}});
  await minuteJob();
  const first=[...boat().machines.values()][0];
  first.state="error";
  await minuteJob();
  assert.equal(boat().machines.has(first.id),false,"the broken machine is deleted");
  await minuteJob();
  assert.equal(boat().machines.size,1);
  const second=[...boat().machines.values()][0];
  assert.notEqual(second.id,first.id);
  assert.notEqual(second.env.KUVO_RENTAL_CLAIM,first.env.KUVO_RENTAL_CLAIM);
});

for (const outcome of ["failing", "disappearing"]) it(`machines that keep ${outcome} before they claim are made again, a few times in a row at most`, async () => {
  await setCapacity(2);
  const token=await signIn("setup-fails@example.com");
  const {sandboxId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-fails"}});
  await minuteJob();
  const made:string[]=[];
  for(let i=0;i<FAILED_MAKES;i++){
    assert.equal(boat().machines.size,1,`machine ${i+1} is made`);
    const machine=[...boat().machines.values()][0];
    made.push(machine.id);
    if (outcome === "disappearing") boat().machines.delete(machine.id);
    else machine.state="error";
    await minuteJob();
    assert.equal(boat().machines.has(machine.id),false,"the machine that will never claim is deleted");
    assert.equal((await call("GET",path,{token})).json.phase,i<FAILED_MAKES-1?"getting_ready":"failed");
    await minuteJob();
  }
  assert.equal(new Set(made).size,FAILED_MAKES,"each a new machine, with a fresh claim");
  assert.equal(boat().machines.size,0,`no more after ${FAILED_MAKES} in a row`);
  clock.advance(HOUR);await minuteJob();
  assert.equal(boat().machines.size,0,"not later either, until the service restarts");
  // Its owner sees it couldn't be made, the admin is told, and boat isn't paused: it didn't refuse.
  assert.equal((await call("GET","/v1/subscriptions",{token})).json.subscriptions[0].sandbox.state,"failed");
  assert.equal(failedMails().length,1);
  assert.deepEqual(deps().db.all<{failure:string;refund:string}>("SELECT failure, refund FROM rentals WHERE failure IS NOT NULL").map(r=>[r.failure,r.refund]),[["machine_failed","done"]]);
  assert.deepEqual((await overview()).providerPauses,[]);

  // Paid, it was refunded and its plan ended: a restart doesn't make it again.
  const madeFor=()=>[...boat().machines.values()].filter(m=>m.labels["kuvo-rental"]===sandboxId).length;
  assert.equal(madeFor(),0);
  await restart();await minuteJob();
  assert.equal(madeFor(),0,"refunded: not made again");
  assert.equal(creem().refundsAsked().length,1);
});

it("a rental whose machine boat already deleted ends as deleted, in the export window too", async () => {
  await setCapacity(2);
  const token=await signIn("vanished@example.com");
  const {sandboxId,subscriptionId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-vanished"}});
  await minuteJob();
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"export");
  boat().machines.clear();
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"deleted");
});

it("a lost create with no confirmed ID never spends export time", async () => {
  await setCapacity(2);
  const token=await signIn("lost@example.com");
  const {sandboxId,subscriptionId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-lost"}});
  boat().loseCreate=true;boat().hideMachines=true;
  await minuteJob();
  boat().machines.clear();
  await deliver(creem().refund(subscriptionId));await minuteJob();
  assert.equal((await call("GET",path,{token})).json.exportUntil,null);
  clock.advance(2*HOUR);await minuteJob();
  assert.equal((await call("GET",path,{token})).json.revoke,false);
});

it("a guest woken for work may work while boat still reads it as resuming; a refresh-only wake stays fenced", async () => {
  await setCapacity(2);
  const token = await signIn("cold-wake@example.com");
  const { sandboxId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  await call("POST", `${path}/bind`, { token, body: { setupId: "setup-cold" } });
  await minuteJob();
  const machine = [...boat().machines.values()][0];
  const guest = generateKeyPairSync("x25519");
  const computerKey = guest.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const registered = await call("POST", `${path}/claim`, { body: { claim: machine.env.KUVO_RENTAL_CLAIM, computerKey } });
  assert.equal(registered.status, 200, registered.text);
  assert.equal((await call("POST", `${path}/bind`, { token, body: { setupId: "setup-cold", computerKey, invitation: "opaque" } })).status, 200);
  const brokerKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(registered.json.brokerKey, "base64url")]), format: "der", type: "spki" });
  const key = diffieHellman({ privateKey: guest.privateKey, publicKey: brokerKey }).toString("hex");
  let nonce = 0, demandRevision = 0;
  const heartbeat = async (drained: boolean) => {
    const at = clock.now();
    nonce++;
    const proof = createHmac("sha256", key).update(JSON.stringify(["rental-heartbeat-v1", sandboxId, nonce, at, 0, null, drained, true, demandRevision])).digest("hex");
    const answer = await call("POST", `${path}/heartbeat`, { body: { nonce, at, revision: 0, deadline: null, drained, joined: true, demandRevision, proof } });
    assert.equal(answer.status, 200, answer.text);
    demandRevision = answer.json.demandRevision;
    return answer.json;
  };
  await heartbeat(false);
  assert.equal((await call("POST", `${path}/joined`, { token, body: { setupId: "setup-cold", computerKey } })).status, 200);
  await heartbeat(false);
  await minuteJob();
  // Idle, it's stopped.
  clock.advance(15 * MINUTE);
  await heartbeat(true);
  await minuteJob();
  await minuteJob();
  assert.equal(machine.state, "archived");
  boat().slowResumes = true;
  // Its owner wakes it: boat answers "resuming", and its guest's first heartbeat comes before boat says ready.
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 202);
  await minuteJob();
  assert.equal(machine.state, "resuming");
  assert.equal((await call("GET", path, { token })).json.phase, "resuming");
  assert.equal((await heartbeat(false)).mayWork, true, "a cold-woken resident starts working, not exiting once");
  boat().finishResumes();
  await minuteJob();
  assert.equal((await heartbeat(false)).mayWork, true);
  // Back to sleep; a week on, its disk is refreshed with no one asking: that wake never works.
  clock.advance(15 * MINUTE);
  await heartbeat(true);
  await minuteJob();
  await minuteJob();
  assert.equal(machine.state, "archived");
  clock.advance(7 * DAY);
  await minuteJob();
  assert.equal(machine.state, "resuming");
  assert.equal((await heartbeat(false)).mayWork, false, "retention-only boot must stay fenced");
});

it("a lasting refusal supersedes the imported limits pause even when limits recover that minute", async () => {
  await setCapacity(2);
  await bound("overlap@example.com");
  openProviderPause(deps(), "boat", "refused", "Boat limits could not be checked", "limits_unreadable");
  boat().refuseCreates = { status: 403, code: "api_key_action_forbidden" };
  await minuteJob();
  assert.deepEqual((await overview()).providerPauses.filter((p: any) => !p.endedAt).map((p: any) => p.kind), ["refused"]);
  assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
});

it("a different pause and a different scope each reach the owner inside the mail cooldown", async () => {
  boat().limits.startWindowFull = true;
  await minuteJob();
  const count = () => mail.to(ADMIN_EMAIL).length;
  assert.equal(count(), 1);
  boat().limits.startWindowFull = false;
  boat().failNext = { prefix: "/limits", status: 404, code: "not_found" };
  await minuteJob();
  assert.equal(count(), 2);
  boat().forbidden.add("/limits");
  await minuteJob();
  assert.equal(count(), 3);
  boat().forbidden.add("/me");
  await checkAccess();
  assert.equal(count(), 4);
  await checkAccess();
  await minuteJob();
  assert.equal(count(), 4);
});

it("a restart never replays an uncertain create with a changed broker and recovers its machine", async () => {
  await setCapacity(2);
  const rental = await bound("restart@example.com");
  boat().loseCreate = true;
  boat().hideMachines = true;
  await minuteJob();
  const machine = [...boat().machines.values()][0];
  deps().config.rentals!.brokerUrl = new URL("https://new-broker.test");
  await restart();
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(creates(), 1);
  boat().hideMachines = false;
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(db().get<{machine_id: string}>("SELECT machine_id FROM rentals WHERE sandbox_id=?", rental.sandboxId)?.machine_id, machine.id);
});

it("a machine made despite a refusal cannot strand a rental with the previous claim", async () => {
  await setCapacity(2);
  const rental = await bound("orphan@example.com");
  boat().refuseAfterCreate = true;
  await minuteJob();
  const first = [...boat().machines.values()][0];
  for (let i = 0; i < 4; i++) { clock.advance(MINUTE); await minuteJob(); }
  assert.equal(boat().machines.size, 1);
  const current = [...boat().machines.values()][0];
  assert.notEqual(current.id, first.id);
  const computerKey = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const claimed = await call("POST", `/v1/rentals/${rental.sandboxId}/claim`, { body: { computerKey, claim: current.env.KUVO_RENTAL_CLAIM } });
  assert.equal(claimed.status, 200);
});

it("one authentication outage does not cancel a paid order, a persistent refusal still does", async () => {
  await setCapacity(2);
  const rental = await bound("auth@example.com");
  boat().refuseCreates = { status: 401, code: "unauthorized" };
  await minuteJob();
  assert.equal((await rental.sandbox()).state, "starting");
  boat().refuseCreates = null;
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.deepEqual(creem().refundsAsked(), []);
  const second = await bound("auth2@example.com");
  boat().refuseCreates = { status: 401, code: "unauthorized" };
  await minuteJob();
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await second.sandbox()).refunded, true);
});

it("an unregistered machine cannot stay pending after its claim expires", async () => {
  await setCapacity(2);
  const rental = await bound("unregistered@example.com");
  for (let n = 0; n < FAILED_MAKES; n++) {
    await minuteJob();
    assert.equal(boat().machines.size, 1);
    clock.advance(CLAIM_LIFE);
    await minuteJob();
    assert.equal(boat().machines.size, 0);
  }
  assert.equal((await rental.sandbox()).refunded, true);
  assert.equal(creates(), FAILED_MAKES);
});

it("a cancellation during provisioning cannot become a new refund when the create is refused", async () => {
  await setCapacity(2);
  const rental = await bound("race@example.com");
  const sub = (await call("GET", "/v1/subscriptions", { token: rental.token })).json.subscriptions[0];
  const gate = boat().pauseNextCreate();
  boat().refuseCreates = { status: 403, code: "api_key_action_forbidden" };
  const tick = minuteJob();
  await gate.received;
  try {
    await deliver(endPeriod(sub.id));
  } finally {
    gate.release();
    await tick;
  }
  assert.deepEqual(creem().refundsAsked(), []);
  assert.deepEqual((await overview()).failedRentals, []);
});

it("a limits check that remains unavailable retries a missed pause mail", async () => {
  const failLimits = () => { boat().failNext = { prefix: "/limits", status: 400, code: "invalid_request" }; };
  mail.failing = true;
  failLimits();
  await minuteJob();
  mail.failing = false;
  for (let i = 0; i < 2; i++) {
    clock.advance(MINUTE);
    failLimits();
    await minuteJob();
  }
  assert.equal(mail.to(ADMIN_EMAIL).length, 1);
  await minuteJob();
  assert.equal((await overview()).providerPauses.filter((p: any) => p.endedAt === null).length, 0);
});

it("a create in the last two hours can retry unchanged without extending its lease past expiry", async () => {
  await setCapacity(2);
  const rental = await bound("late-create@example.com");
  const end = clock.now() + HOUR;
  db().run("UPDATE subscriptions SET period_end = ?, status = 'scheduled_cancel'", end);
  boat().refuseCreates = { status: 503, code: "service_unavailable" };
  await minuteJob();
  assert.equal(creates(), 1);
  boat().refuseCreates = null;
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(creates(), 2);
  const bodies = boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").map(c => c.body);
  assert.deepEqual(bodies[1], bodies[0]);
  assert.ok(clock.now() + bodies[1].ttlSeconds * 1000 <= end);
  await registerMachine(rental.sandboxId);
});

it("a wake whose work can't be written down leaves the service running, and the next round does it", async t => {
  await setCapacity(4);
  const token = await signIn("full@example.com");
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-full" } });
  const run = db().run.bind(db());
  let full = false;
  const disk = t.mock.method(db(), "run", (sql: string, ...values: never[]) => {
    if (full) throw new Error("database or disk is full");
    if (sql.includes("demand=1,")) full = true;
    return run(sql, ...values);
  });
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/wake`, { token })).status, 202);
  // An error nobody hears would end the process here, and so this test.
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.ok(full);
  disk.mock.restore();
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
});
