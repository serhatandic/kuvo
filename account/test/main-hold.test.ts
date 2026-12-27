// A rented computer that's still its owner's main computer when its export window ends is kept,
// at most 7 more days, for main to move to another of their computers. Its own signed heartbeat
// says it's main; the account's own computer (the one with the sign-in, never the rental) says
// when main is another computer, in a header on its account calls, while the rental is stopped.
// An older box that never says is erased on time, as before.
import assert from "node:assert/strict";
import { createHmac, createPublicKey, diffieHellman, generateKeyPairSync } from "node:crypto";
import { it } from "node:test";
import { mainComputerHeldMail } from "../src/mail.ts";
import { EXPORT_WINDOW, HANDOVER_AGAIN, HANDOVER_WAKE, MAIN_HOLD } from "../src/rentals.ts";
import { boat, buy, call, clock, creem, endPeriod, DAY, db, deliver, mail, MINUTE, minuteJob, overview, paid, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

/** A paid rental, made, claimed and heartbeating as a box would; `beat(isMain)` sends one heartbeat (undefined: an older box). */
async function rental(email: string) {
  await setCapacity(10);
  const token = await signIn(email);
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  assert.equal((await call("POST", `${path}/bind`, { token, body: { setupId: "setup-main" } })).status, 200);
  await minuteJob();
  const machine = [...boat().machines.values()].find((m) => m.labels["kuvo-rental"] === sandboxId)!;
  const guest = generateKeyPairSync("x25519");
  const computerKey = guest.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const claimed = await call("POST", `${path}/claim`, { body: { claim: machine.env.KUVO_RENTAL_CLAIM, computerKey } });
  assert.equal(claimed.status, 200, claimed.text);
  const brokerKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(claimed.json.brokerKey, "base64url")]), format: "der", type: "spki" });
  const shared = diffieHellman({ privateKey: guest.privateKey, publicKey: brokerKey }).toString("hex");
  let nonce = 0;
  /** Sends a heartbeat; `signedMain` is what the proof covers when it differs from what's sent (UNSIGNED: nothing). */
  const send = (isMain: unknown, signedMain: unknown = isMain) => {
    const at = clock.now();
    nonce++;
    const signed: unknown[] = ["rental-heartbeat-v1", sandboxId, nonce, at, 0, null, false, false, 0];
    if (signedMain !== undefined && signedMain !== UNSIGNED) signed.push(signedMain);
    const proof = createHmac("sha256", shared).update(JSON.stringify(signed)).digest("hex");
    return call("POST", `${path}/heartbeat`, { body: { nonce, at, revision: 0, deadline: null, drained: false, joined: false, demandRevision: 0, proof, ...(isMain === undefined ? {} : { isMain }) } });
  };
  const beat = async (isMain?: boolean) => {
    const answer = await send(isMain);
    assert.equal(answer.status, 200, answer.text);
  };
  const state = () => ({ ...db().get<{ phase: string; is_main: number; erase_held_at: number | null; erase_hold_mailed: number; deleted_at: number | null }>(
    "SELECT phase, is_main, erase_held_at, erase_hold_mailed, deleted_at FROM rentals WHERE sandbox_id = ?", sandboxId)! });
  const accountId = db().get<{ account_id: string }>("SELECT account_id FROM sandboxes WHERE id = ?", sandboxId)!.account_id;
  /** Ends the plan now; returns when its export window ends. */
  const end = async () => {
    await deliver(endPeriod(subscriptionId));
    await minuteJob();
    return db().get<{ ended_at: number }>("SELECT ended_at FROM rentals WHERE sandbox_id = ?", sandboxId)!.ended_at + EXPORT_WINDOW;
  };
  /** An account call from the owner's own computer, naming the computer holding a setup's main (this rental's setup unless given). */
  const accountCall = (mainComputer?: string, setup = "setup-main") =>
    call("GET", "/v1/subscriptions", { token, headers: mainComputer === undefined ? {} : { "kuvo-main-computer": `${setup} ${mainComputer}` } });
  return { token, sandboxId, subscriptionId, machineId: machine.id, computerKey, accountId, send, beat, state, end, accountCall };
}

const UNSIGNED = Symbol("unsigned");
const machineKept = (machineId: string) => boat().machines.has(machineId);
/** The owner's Mac, as its computer key. */
const MAC = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
const holdMails = (to: string, plan = "starter" as const, erasesAt: number) =>
  mail.sent.map(({ idempotencyKey, ...m }) => m).filter((m) => JSON.stringify(m) === JSON.stringify(mainComputerHeldMail(to, plan, erasesAt))).length;

it("still main at the window's end: kept and the owner mailed once; erased once its own setup's Mac says it's main, with the rental stopped", async () => {
  const r = await rental("main@example.com");
  await r.beat(true);
  const windowEnd = await r.end();
  const erasesAt = windowEnd + MAIN_HOLD;

  clock.at = windowEnd + MINUTE;
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.deepEqual(r.state(), { phase: "export", is_main: 1, erase_held_at: windowEnd + MINUTE, erase_hold_mailed: 1, deleted_at: null });
  assert.equal(holdMails("main@example.com", "starter", erasesAt), 1);
  const sandboxShown = async () => (await r.accountCall()).json.subscriptions.find((s: { id: string }) => s.id === r.subscriptionId).sandbox;
  assert.equal((await sandboxShown()).erasesAt, new Date(erasesAt).toISOString(), "the owner's own record says when it's erased anyway");
  assert.deepEqual((await overview()).mainHolds, [{
    sandboxId: r.sandboxId, accountId: r.accountId, provider: "boat",
    heldSince: new Date(windowEnd + MINUTE).toISOString(), erasesAt: new Date(erasesAt).toISOString(), mailed: true,
  }]);

  // It's stopped and can't send anything more.
  assert.equal(boat().machines.get(r.machineId)!.state, "archived");
  const lastHeartbeat = db().get<{ heart_at: number }>("SELECT heart_at FROM rentals WHERE sandbox_id = ?", r.sandboxId)!.heart_at;

  // Days on: account calls that don't say, that name the rental itself as main, say nothing
  // readable, or speak for another setup change nothing; no second mail.
  clock.advance(2 * DAY);
  for (const header of [undefined, r.computerKey, "not-a-computer-key"]) assert.equal((await r.accountCall(header)).status, 200);
  assert.equal((await call("GET", "/v1/subscriptions", { token: r.token, headers: { "kuvo-main-computer": MAC } })).status, 200, "no setup");
  assert.equal((await r.accountCall(MAC, "setup-other")).status, 200);
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.equal(r.state().is_main, 1);
  assert.equal(holdMails("main@example.com", "starter", erasesAt), 1);

  // The owner opens Kuvo on their Mac, which takes main and says so: the next minute erases it.
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.deepEqual((await overview()).mainHolds, []);
  assert.equal((await sandboxShown()).erasesAt, null, "no longer held");
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().phase, "deleted");
  assert.notEqual(r.state().deleted_at, null);
  assert.equal(db().get<{ heart_at: number }>("SELECT heart_at FROM rentals WHERE sandbox_id = ?", r.sandboxId)!.heart_at, lastHeartbeat, "no heartbeat from it");
});

it("a live main keeps being main through the Mac's calls, and is held when its plan ends while it sleeps", async () => {
  const r = await rental("sleeper@example.com");
  await r.beat(true);
  // Live: the Mac's call (it may hold main while the rental sleeps) doesn't touch it.
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 1);
  // Its plan ends while it's still main: stopped, and at the window's end it's held; the Mac's next call ends the hold.
  const windowEnd = await r.end();
  assert.equal(boat().machines.get(r.machineId)!.state, "archived");
  clock.at = windowEnd;
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.equal(r.state().erase_held_at, windowEnd);
  assert.equal(holdMails("sleeper@example.com", "starter", windowEnd + MAIN_HOLD), 1);
  assert.equal((await r.accountCall(MAC)).status, 200);
  clock.advance(DAY);
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().phase, "deleted");
});

it("in the gap before its renewal is read back it's still live: the Mac's calls leave it main", async () => {
  const r = await rental("renewing@example.com");
  await r.beat(true);
  const periodEnd = db().get<{ period_end: number }>("SELECT period_end FROM subscriptions WHERE id = ?", r.subscriptionId)!.period_end;
  clock.at = periodEnd + MINUTE;
  await minuteJob();
  // (The gap: its period is over, Creem hasn't said it renewed, and nothing has ended it.)
  assert.equal(db().get<{ state: string }>("SELECT state FROM sandboxes WHERE id = ?", r.sandboxId)!.state, "live");
  assert.equal(db().get<{ ended_at: number | null }>("SELECT ended_at FROM rentals WHERE sandbox_id = ?", r.sandboxId)!.ended_at, null);
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 1);
});

it("main moved to the Mac during the export window: erased on time at the window's end, with no hold and no mail", async () => {
  const r = await rental("moved@example.com");
  await r.beat(true);
  const windowEnd = await r.end();
  clock.advance(DAY);
  assert.equal((await r.accountCall(MAC, "setup-other")).status, 200);
  assert.equal(r.state().is_main, 1, "another setup's main says nothing about this one");
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 0);
  clock.at = windowEnd + DAY;
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().phase, "deleted");
  assert.equal(r.state().erase_held_at, null);
  assert.equal(holdMails("moved@example.com", "starter", windowEnd + MAIN_HOLD), 0);
});

it("resubscribed, it's main again only once its own heartbeat says so", async () => {
  const r = await rental("back@example.com");
  await r.beat(true);
  await r.end();
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 0);
  const held = await call("POST", "/v1/holds", { token: r.token, body: { plan: "starter", billing: "monthly", resubscribe: r.sandboxId } });
  assert.equal(held.status, 201, held.text);
  assert.equal((await paid(r.token, held.json)).sandboxId, r.sandboxId);
  await minuteJob();
  assert.equal(r.state().is_main, 0);
  await r.beat(true);
  assert.equal(r.state().is_main, 1);
  // Live again: the Mac's calls leave it.
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 1);
});

it("another account's Mac naming the same setup leaves the hold", async () => {
  const r = await rental("mine@example.com");
  await r.beat(true);
  const windowEnd = await r.end();
  clock.at = windowEnd;
  await minuteJob();
  assert.equal(r.state().erase_held_at, windowEnd);
  const other = await signIn("someone-else@example.com");
  assert.equal((await call("GET", "/v1/subscriptions", { token: other, headers: { "kuvo-main-computer": `setup-main ${MAC}` } })).status, 200);
  await minuteJob();
  assert.equal(r.state().is_main, 1);
  assert.equal(machineKept(r.machineId), true);
});

it("main never moves: erased anyway 7 days after the window", async () => {
  const r = await rental("stuck@example.com");
  await r.beat(true);
  const windowEnd = await r.end();

  clock.at = windowEnd + MAIN_HOLD - MINUTE;
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.equal(r.state().deleted_at, null);

  clock.at = windowEnd + MAIN_HOLD;
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().phase, "deleted");
  assert.deepEqual((await overview()).mainHolds, []);
});

it("an older computer also gets the quiet day", async () => {
  const r = await rental("older@example.com");
  await r.beat();
  const windowEnd = await r.end();
  clock.at = windowEnd + DAY;
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.deepEqual({ ...r.state(), deleted_at: r.state().deleted_at !== null }, { phase: "deleted", is_main: 0, erase_held_at: null, erase_hold_mailed: 0, deleted_at: true });
  assert.deepEqual((await overview()).mainHolds, []);
});

it("a full refund respects both export and main retention", async () => {
  const r = await rental("refund-main@example.com");
  await r.beat(true);
  assert.equal((await deliver(creem().refund(r.subscriptionId))).status, 200);
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  clock.advance(EXPORT_WINDOW + MAIN_HOLD);
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().erase_held_at, null);
});

it("being main is only taken from a heartbeat that signs it", async () => {
  const r = await rental("signed@example.com");
  // Sent but not signed, or signed as the opposite: refused, and nothing changes.
  assert.equal((await r.send(true, UNSIGNED)).status, 401);
  assert.equal((await r.send(true, false)).status, 401);
  assert.equal((await r.send("yes")).json.error, "invalid_request");
  assert.equal(r.state().is_main, 0);
  await r.beat(true);
  assert.equal(r.state().is_main, 1);
  // A heartbeat that doesn't say (an older box again) leaves what was last said.
  await r.beat();
  assert.equal(r.state().is_main, 1);
  await r.beat(false);
  assert.equal(r.state().is_main, 0);
});

it("a plan that won't renew tells its rental when it ends, so a main sandbox can hand main back while it still runs", async () => {
  const r = await rental("ends@example.com");
  const periodEnd = () => db().get<{ period_end: number }>("SELECT period_end FROM subscriptions WHERE id = ?", r.subscriptionId)!.period_end;
  const endsAt = async () => { const answer = await r.send(true); assert.equal(answer.status, 200, answer.text); return answer.json.endsAt; };
  assert.equal(await endsAt(), null, "a plan that renews says no end");
  const cancelled = await call("POST", `/v1/subscriptions/${r.subscriptionId}/cancel`, { token: r.token });
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.equal(await endsAt(), periodEnd());
  // Ended: nothing more to hand back before.
  await r.end();
  assert.equal(await endsAt(), null);
});

it("ended while main: started only to hand main over, one start at a time and at most one per half hour, stopped once it's main no more or its time is up", async () => {
  const r = await rental("handover@example.com");
  // (Joined its setup, as only a joined one can be main.)
  db().run("UPDATE rentals SET joined_at = ? WHERE sandbox_id = ?", clock.now(), r.sandboxId);
  await r.beat(true);
  await r.end();
  const machine = () => boat().machines.get(r.machineId)!;
  const handover = () => db().get<{ handover_until: number | null }>("SELECT handover_until FROM rentals WHERE sandbox_id = ?", r.sandboxId)!.handover_until;
  const wake = (body?: object) => call("POST", `/v1/rentals/${r.sandboxId}/wake`, { token: r.token, body });
  assert.equal(machine().state, "archived");

  // A wake as for work, or one another account asks for, starts nothing once the plan has ended.
  assert.equal((await wake()).status, 409);
  assert.equal((await wake({ handover: false })).status, 409);
  const other = await signIn("someone-else@example.com");
  assert.equal((await call("POST", `/v1/rentals/${r.sandboxId}/wake`, { token: other, body: { handover: true } })).status, 404);
  await minuteJob();
  assert.equal(machine().state, "archived");

  // Asked to hand main over: started, for that only. Asked again meanwhile, nothing more; the
  // minute keeps it running; export waits for it to stop again.
  const asked = clock.now();
  assert.equal((await wake({ handover: true })).status, 202);
  await minuteJob();
  assert.equal(machine().state, "ready");
  assert.equal(handover(), asked + HANDOVER_WAKE);
  assert.equal((await wake({ handover: true })).status, 202);
  assert.equal(handover(), asked + HANDOVER_WAKE, "one start at a time");
  await minuteJob();
  assert.equal(machine().state, "ready");
  assert.notEqual((await call("GET", `/v1/rentals/${r.sandboxId}/export?format=chunks-v1`, { token: r.token })).status, 200);
  assert.equal(r.state().phase, "export");

  // Its time is up without handing main over: stopped, still main and kept.
  clock.at = asked + HANDOVER_WAKE;
  await minuteJob();
  assert.equal(machine().state, "archived");
  assert.equal(handover(), null);
  assert.equal(r.state().is_main, 1);

  // Not again within half an hour of the last ask; then again. The Mac it hands main to says it's
  // main first: it still runs until it says so itself. Then it's stopped at the next minute, and
  // never started for it again.
  assert.equal((await wake({ handover: true })).status, 429);
  clock.at = asked + HANDOVER_AGAIN;
  assert.equal((await wake({ handover: true })).status, 202);
  await minuteJob();
  assert.equal(machine().state, "ready");
  assert.equal((await r.accountCall(MAC)).status, 200);
  assert.equal(r.state().is_main, 0);
  await minuteJob();
  assert.equal(machine().state, "ready", "runs until it says it's main no more");
  await r.beat(false);
  assert.equal(handover(), null);
  await minuteJob();
  assert.equal(machine().state, "archived");
  clock.advance(HANDOVER_AGAIN);
  assert.equal((await wake({ handover: true })).status, 409);
});
