// A rented computer that's still its owner's main computer when its export window ends is kept,
// at most 7 more days, for main to move to another of their computers: its last signed heartbeat
// says which. An older box that never says is erased on time, as before.
import assert from "node:assert/strict";
import { createHmac, createPublicKey, diffieHellman, generateKeyPairSync } from "node:crypto";
import { it } from "node:test";
import { mainComputerHeldMail } from "../src/mail.ts";
import { EXPORT_WINDOW, MAIN_HOLD } from "../src/rentals.ts";
import { boat, buy, call, clock, creem, DAY, db, deliver, mail, MINUTE, minuteJob, overview, setCapacity, signIn, useService } from "./http.ts";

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
    await deliver(creem().setStatus(subscriptionId, "canceled"));
    await minuteJob();
    return db().get<{ ended_at: number }>("SELECT ended_at FROM rentals WHERE sandbox_id = ?", sandboxId)!.ended_at + EXPORT_WINDOW;
  };
  return { token, sandboxId, subscriptionId, machineId: machine.id, accountId, send, beat, state, end };
}

const UNSIGNED = Symbol("unsigned");
const machineKept = (machineId: string) => boat().machines.has(machineId);
const holdMails = (to: string, plan = "starter" as const, erasesAt: number) =>
  mail.sent.filter((m) => JSON.stringify(m) === JSON.stringify(mainComputerHeldMail(to, plan, erasesAt))).length;

it("still main at the window's end: kept and the owner mailed once; erased as soon as a heartbeat says main has moved", async () => {
  const r = await rental("main@example.com");
  await r.beat(true);
  const windowEnd = await r.end();
  const erasesAt = windowEnd + MAIN_HOLD;

  clock.at = windowEnd + MINUTE;
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.deepEqual(r.state(), { phase: "export", is_main: 1, erase_held_at: windowEnd + MINUTE, erase_hold_mailed: 1, deleted_at: null });
  assert.equal(holdMails("main@example.com", "starter", erasesAt), 1);
  assert.deepEqual((await overview()).mainHolds, [{
    sandboxId: r.sandboxId, accountId: r.accountId, provider: "boat",
    heldSince: new Date(windowEnd + MINUTE).toISOString(), erasesAt: new Date(erasesAt).toISOString(), mailed: true,
  }]);

  // Days on, still main: still kept, no second mail.
  clock.advance(2 * DAY);
  await r.beat(true);
  await minuteJob();
  assert.equal(machineKept(r.machineId), true);
  assert.equal(holdMails("main@example.com", "starter", erasesAt), 1);

  // Main moved to another computer: the next minute erases it.
  await r.beat(false);
  assert.deepEqual((await overview()).mainHolds, []);
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.equal(r.state().phase, "deleted");
  assert.notEqual(r.state().deleted_at, null);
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

it("an older box that never says is erased at the window's end, as before", async () => {
  const r = await rental("older@example.com");
  await r.beat();
  const windowEnd = await r.end();
  clock.at = windowEnd;
  await minuteJob();
  assert.equal(machineKept(r.machineId), false);
  assert.deepEqual({ ...r.state(), deleted_at: r.state().deleted_at !== null }, { phase: "deleted", is_main: 0, erase_held_at: null, erase_hold_mailed: 0, deleted_at: true });
  assert.deepEqual((await overview()).mainHolds, []);
});

it("a full refund erases at once even while it's main", async () => {
  const r = await rental("refund-main@example.com");
  await r.beat(true);
  await deliver(creem().setStatus(r.subscriptionId, "canceled"));
  assert.equal((await deliver(creem().refund(r.subscriptionId))).status, 200);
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
