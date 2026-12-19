// A run of failures: paid sandboxes that couldn't be made for two different accounts within a day
// pause every provider until the admin ends it, and the admin is mailed them once. The real service,
// its SQLite, and the Creem and boat stand-ins. Only final, paid failures count.
import assert from "node:assert/strict";
import { it, mock } from "node:test";
import { FAILED_MAKES } from "../src/rentals.ts";
import { ADMIN_EMAIL, DAY, HOUR, MINUTE, admin, boat, buy, call, clock, creem, deliver, deps, hold, mail, minuteJob, overview, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

async function quietly<T>(work: () => Promise<T>): Promise<T> {
  const error = mock.method(console, "error", () => {});
  const warn = mock.method(console, "warn", () => {});
  try { return await work(); } finally { error.mock.restore(); warn.mock.restore(); }
}
const minute = () => quietly(() => minuteJob());

/** A bought rental its owner's main computer has bound, so the service may make it. */
async function bound(email: string, token?: string) {
  token ??= await signIn(email);
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: `setup-${sandboxId}` } });
  return { token, sandboxId, subscriptionId };
}
const row = (id: string) => deps().db.get<{ machine_id: string | null; phase: string; failure: string | null }>(
  "SELECT machine_id, phase, failure FROM rentals WHERE sandbox_id = ?", id)!;
// (A grant's rental row is written on its first minute.)
const machineOf = (id: string) => boat().machines.get(deps().db.get<{ machine_id: string | null }>("SELECT machine_id FROM rentals WHERE sandbox_id = ?", id)?.machine_id ?? "");

/** Its machines' setup fails, `times` in a row (FAILED_MAKES of them: it can't be made, for good). */
async function setupFails(id: string, times = FAILED_MAKES) {
  for (let i = 0; i < times; i++) {
    if (!machineOf(id)) await minute();
    const machine = machineOf(id);
    assert.ok(machine, `a machine is made for ${id}`);
    machine.state = "ready"; machine.setupStatus = "failed";
    await minute();
  }
}
const failsForGood = async (email: string) => { const rental = await bound(email); await setupFails(rental.sandboxId); return rental; };

const tripped = async () => (await overview()).providerPauses.filter((p: any) => p.kind === "failures" && p.endedAt === null);
const runMails = () => mail.to(ADMIN_EMAIL).filter((m) => m.subject === "Kuvo Account: Sandbox sales are paused: a run of failures");
const failedMails = () => mail.to(ADMIN_EMAIL).filter((m) => m.subject === "Kuvo Account: A sandbox couldn't be made");

it("two paid sandboxes that couldn't be made, for two accounts within a day, pause every sale until the admin ends it, mailed once", async () => {
  await setCapacity(10);
  const running = await bound("running@example.com");
  await minute();
  await registerMachine(running.sandboxId);
  const first = await failsForGood("first@example.com");
  assert.equal(row(first.sandboxId).phase, "failed");
  assert.deepEqual(await tripped(), [], "the first alone doesn't pause");
  assert.equal(failedMails().length, 1, "it's mailed, as every failure is");
  clock.advance(20 * HOUR);
  const second = await failsForGood("second@example.com");
  assert.equal((await tripped()).length, 1, "the second, from another account, pauses");
  assert.equal(runMails().length, 1);
  const text = runMails()[0]!.text;
  for (const id of [first.sandboxId, second.sandboxId]) assert.match(text, new RegExp(`${id} \\(account [^)]+\\): machine_failed: its machine`));
  assert.doesNotMatch(text, new RegExp(running.sandboxId));
  // Nothing more is sold; the sandbox already sold keeps running.
  const refused = await hold(await signIn("later@example.com"), "starter");
  assert.equal(refused.status, 409, refused.text);
  assert.ok(machineOf(running.sandboxId), "the one already sold keeps its machine");
  assert.equal(row(running.sandboxId).phase === "failed", false);
  // It stays paused, a day on and across a restart, and it's mailed once.
  clock.advance(DAY); await restart(); await minute();
  assert.equal((await tripped()).length, 1);
  assert.equal(runMails().length, 1);
  // The admin ends it: the failures it was mailed don't pause again.
  for (const pause of await tripped()) assert.equal((await admin("POST", `/pauses/${pause.id}/end`)).status, 200);
  clock.advance(MINUTE);
  await failsForGood("third@example.com");
  assert.deepEqual(await tripped(), [], "one new failure after it ended isn't a run");
  assert.equal(runMails().length, 1);
});

it("one paid sandbox that couldn't be made doesn't pause", async () => {
  await setCapacity(4);
  await failsForGood("alone@example.com");
  assert.equal(failedMails().length, 1);
  assert.deepEqual(await tripped(), []);
  assert.equal((await hold(await signIn("buyer@example.com"), "starter")).status, 201);
});

it("two failures 25 hours apart don't pause", async () => {
  await setCapacity(4);
  await failsForGood("monday@example.com");
  clock.advance(25 * HOUR);
  await failsForGood("tuesday@example.com");
  assert.deepEqual(await tripped(), []);
  assert.equal(runMails().length, 0);
});

it("a granted sandbox that couldn't be made doesn't count", async () => {
  await setCapacity(4);
  assert.equal((await admin("POST", "/grants", { email: "granted@example.com", plan: "starter", note: "test" })).status, 201);
  const token = await signIn("granted@example.com");
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: "set_grantedgrantedgranted1" } })).status, 201);
  const granted = deps().db.get<{ id: string }>("SELECT s.id FROM sandboxes s JOIN accounts a ON a.id = s.account_id WHERE a.email = ?", "granted@example.com")!.id;
  await setupFails(granted);
  assert.equal(row(granted).phase, "failed");
  await failsForGood("paid@example.com");
  assert.deepEqual(await tripped(), []);
});

it("two failures from the same account count as one", async () => {
  await setCapacity(4);
  const token = await signIn("twice@example.com");
  const one = await bound("twice@example.com", token);
  await setupFails(one.sandboxId);
  const two = await bound("twice@example.com", token);
  await setupFails(two.sandboxId);
  assert.deepEqual([row(one.sandboxId).failure, row(two.sandboxId).failure], ["machine_failed", "machine_failed"]);
  assert.deepEqual(await tripped(), []);
});

it("a sandbox still being tried again doesn't count", async () => {
  await setCapacity(4);
  const trying = await bound("trying@example.com");
  await setupFails(trying.sandboxId, FAILED_MAKES - 1);
  assert.equal(row(trying.sandboxId).phase, "getting_ready");
  await failsForGood("failed@example.com");
  assert.deepEqual(await tripped(), []);
});

it("a sandbox taking longer than expected doesn't count", async () => {
  await setCapacity(4);
  boat().refuseCreates = { status: 503, code: "service_unavailable" };
  const token = await signIn("slow@example.com");
  const slow = await bound("slow@example.com", token);
  for (let i = 0; i < 40; i++) { clock.advance(MINUTE); await minute(); }
  assert.equal((await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox.slow, true);
  // (boat answering 503 that long paused it by itself: ended here, so the next one is sold.)
  boat().refuseCreates = null;
  for (const pause of (await overview()).providerPauses.filter((p: any) => p.endedAt === null)) await admin("POST", `/pauses/${pause.id}/end`);
  await failsForGood("failed@example.com");
  assert.equal(row(slow.sandboxId).failure, null);
  assert.deepEqual(await tripped(), []);
});

it("a sandbox its buyer cancels or deletes while it's being made doesn't count", async () => {
  await setCapacity(4);
  const cancelled = await bound("cancels@example.com");
  await minute();
  assert.equal((await call("POST", `/v1/subscriptions/${cancelled.subscriptionId}/cancel`, { token: cancelled.token })).status, 200);
  const deleted = await bound("deletes@example.com");
  await minute();
  await deliver(creem().setStatus(deleted.subscriptionId, "canceled"));
  await minute();
  await failsForGood("failed@example.com");
  assert.deepEqual([row(cancelled.sandboxId).failure, row(deleted.sandboxId).failure], [null, null]);
  assert.deepEqual(await tripped(), []);
});

it("a sandbox whose buyer's computer never signs in to bind it doesn't count", async () => {
  await setCapacity(4);
  const token = await signIn("unbound@example.com");
  const { sandboxId } = await buy(token, "starter");
  for (let i = 0; i < 3; i++) { clock.advance(HOUR); await minute(); }
  await failsForGood("failed@example.com");
  assert.equal(row(sandboxId).failure, null);
  assert.deepEqual(await tripped(), []);
});

it("a sandbox being made when the service restarts doesn't count", async () => {
  await setCapacity(4);
  const restarted = await bound("restarted@example.com");
  await minute();
  assert.ok(machineOf(restarted.sandboxId));
  await restart();
  await minute();
  await failsForGood("failed@example.com");
  assert.equal(row(restarted.sandboxId).failure, null);
  assert.deepEqual(await tripped(), []);
});
