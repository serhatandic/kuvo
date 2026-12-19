// The account service, real SQLite, Creem and Boat HTTP stand-ins, and a simulated guest identity.
// Guest activity and actual peer enrollment/delivery need their own real-box scenarios.
import assert from "node:assert/strict";
import { generateKeyPairSync, createPublicKey, diffieHellman, createHmac, createHash } from "node:crypto";
import { it } from "node:test";
import { FAILED_MAKES } from "../src/rentals.ts";
import { boat, buy, call, clock, creem, DAY, deliver, HOUR, MINUTE, mail, minuteJob, paid, setCapacity, signIn, useService } from "./http.ts";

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
  const heartbeat = async (drained: boolean, revision = 0, deadline: number | null = null, at = clock.now()) => {
    nonce++;
    const proof = createHmac("sha256", key).update(JSON.stringify(["rental-heartbeat-v1", sandboxId, nonce, at, revision, deadline, drained, true, demandRevision])).digest("hex");
    const answer = await call("POST", `${path}/heartbeat`, { body: { nonce, at, revision, deadline, drained, joined: true, demandRevision, proof } });
    assert.equal(answer.status, 200, answer.text);
    demandRevision = answer.json.demandRevision;
    return answer.json;
  };
  const log = t.mock.method(console, "error", () => {});
  const first = await heartbeat(false);
  await heartbeat(true);
  assert.equal(first.invitation, "opaque-encrypted-invitation");
  assert.equal(first.idleSleepSeconds, 3600, "boat's machines sleep after an idle hour");
  assert.equal((await subscription()).state, "starting");
  assert.equal((await own("joined", { setupId: "setup-test", computerKey })).status, 200);
  assert.equal((await own("joined", { setupId: "setup-test", computerKey })).status, 200);
  await heartbeat(false);
  await minuteJob();
  assert.equal((await read()).phase, "ready");
  assert.equal((await subscription()).state, "ready");
  assert.equal((await subscription()).computerKey, computerKey);
  assert.equal("lifecycle" in await subscription(), false);
  assert.equal(machine.ttlSeconds, 7200);
  await heartbeat(true, 0, null, clock.now() - 30_001);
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
  const relay = { "x-real-ip": "" }; // the relay comes over the private network, not through a proxy
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token, body: { setupId:"setup-test", computerKey }, headers: relay })).status, 401);
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token:"test-wake-secret-0123456789abcdefgh", body: { setupId:"setup-test", computerKey } })).status, 404, "a proxied wake is refused, whatever its key");
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay", { token:"test-wake-secret-0123456789abcdefgh", body: { setupId:"setup-test", computerKey }, headers: relay })).status, 202);
  await minuteJob();
  assert.equal(machine.state, "ready");
  assert.equal((await read()).phase, "starting");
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
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  assert.equal((await read()).phase, "export");
  assert.equal(mail.to("renter@example.com").filter(m=>m.subject.endsWith("has ended")).length,1);
  const expiry = (await read()).exportUntil;
  assert.equal(expiry, clock.now() + 3 * DAY);
  assert.equal((await own("wake")).status, 409);
  boat().exportWrongHost=true;
  assert.notEqual((await call("GET", `${path}/export`, { token })).status,200);
  boat().exportWrongHost=false;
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
  // A box released before chunks-v1 gets the same chunks in the shape it reads.
  const released = await call("GET", `${path}/export`, { token });
  assert.equal(released.status, 200, released.text);
  assert.deepEqual([released.json.generation, released.json.inventory], [1, null]);
  assert.deepEqual(released.json.chunks.map((c: any) => [c.snapshotId, c.generation, c.chunkIndex, c.sizeBytes, c.sha256, c.signedUrl]),
    [0, 1].flatMap((generation) => chunks.map((c, index) => ["export", generation, index, c.size, c.sha256, c.url])));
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
  assert.equal((await call("GET", `${path}/export`, { token: stranger })).status, 404);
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
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal((await read()).phase, "deleted");
  assert.equal((await call("GET", `${path}/export`, { token })).status, 409);
});

it("normal cancellation with a partial refund retains disk; full refund erases immediately", async () => {
  await setCapacity(4);
  const token = await signIn("refund@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  await call("POST", `${path}/bind`, { token, body: { setupId: "setup-refund" } });
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  const partial = creem().refund(subscriptionId);
  partial.object.transaction.status = "partially_refunded";
  partial.object.transaction.refunded_amount = 100;
  await deliver(partial);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  await deliver(creem().refund(subscriptionId));
  await minuteJob();
  assert.equal(boat().machines.size, 0);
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
  const machine = [...boat().machines.values()][0];
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  clock.advance(DAY);
  await deliver(creem().renew(subscriptionId));
  await minuteJob();
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 202);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal([...boat().machines.values()][0].id, machine.id);
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  clock.advance(3 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  await deliver(creem().renew(subscriptionId));
  await minuteJob();
  const subs = await call("GET", "/v1/subscriptions", { token });
  assert.equal(subs.json.subscriptions[0].sandbox.state, "ended");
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
  assert.equal((await call("GET",path,{token})).json.phase,"deleting");
  boat().hideMachines=false;await minuteJob();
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
  machine.state="archived";await minuteJob();clock.advance(7*DAY);
  const gate=boat().pauseNextResume();const refresh=minuteJob();
  await gate.received;
  try{assert.equal((await call("POST",`${path}/wake`,{token})).status,202);}finally{gate.release();}
  await refresh;await minuteJob();
  assert.equal(machine.state,"ready");
  assert.equal(boat().calls.filter(c=>c.path.endsWith("/stop")).length,0);
});

it("a create boat refuses outright starts over with a fresh claim once the settings are right", async () => {
  await setCapacity(2);
  const token=await signIn("refused@example.com");
  const {sandboxId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-refused"}});
  boat().refuseCreate="snapshot_not_found"; // say, BOAT_TEMPLATE names nothing yet
  await minuteJob();
  assert.equal(boat().machines.size,0);
  clock.advance(MINUTE);await minuteJob();
  assert.equal(boat().machines.size,1,"the next try makes it");
  const keys=boat().calls.filter(c=>c.method==="POST"&&c.path==="/sandboxes").map(c=>c.headers["idempotency-key"]);
  assert.equal(keys.length,2);
  assert.notEqual(keys[0],keys[1],"a fresh claim is a new create, not a changed body under the old key");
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

it("a machine whose setup failed before it claimed is made again, a few times in a row at most", async () => {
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
    // boat keeps a machine whose setup script failed (say, on apt's lock), and calls it ready.
    machine.state="ready";machine.setupStatus="failed";
    await minuteJob();
    assert.equal(boat().machines.has(machine.id),false,"the machine that will never claim is deleted");
    assert.equal((await call("GET",path,{token})).json.phase,"getting_ready");
    await minuteJob();
  }
  assert.equal(new Set(made).size,FAILED_MAKES,"each a new machine, with a fresh claim");
  assert.equal(boat().machines.size,0,`no more after ${FAILED_MAKES} in a row`);
  clock.advance(HOUR);await minuteJob();
  assert.equal(boat().machines.size,0,"not later either, until the service restarts");
  // A setup still running, or done, is left alone.
  const other=await signIn("setup-runs@example.com");
  const second=await buy(other,"starter");
  await call("POST",`/v1/rentals/${second.sandboxId}/bind`,{token:other,body:{setupId:"setup-runs"}});
  await minuteJob();
  const running=[...boat().machines.values()][0];
  running.state="ready";running.setupStatus="running";
  await minuteJob();clock.advance(MINUTE);await minuteJob();
  assert.equal(boat().machines.has(running.id),true);
});

it("a rental whose machine boat already deleted ends as deleted, in the export window too", async () => {
  await setCapacity(2);
  const token=await signIn("vanished@example.com");
  const {sandboxId,subscriptionId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-vanished"}});
  await minuteJob();
  await deliver(creem().setStatus(subscriptionId,"canceled"));
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"export");
  boat().machines.clear();
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"deleted");
});

it("a lost create that never shows up is given up an hour after its claim, so revoking finishes", async () => {
  await setCapacity(2);
  const token=await signIn("lost@example.com");
  const {sandboxId,subscriptionId}=await buy(token,"starter");
  const path=`/v1/rentals/${sandboxId}`;
  await call("POST",`${path}/bind`,{token,body:{setupId:"setup-lost"}});
  boat().loseCreate=true;boat().hideMachines=true;
  await minuteJob();
  boat().machines.clear();
  await deliver(creem().refund(subscriptionId));await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"deleting");
  clock.advance(2*HOUR);await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"deleted");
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
