// A second provider beside boat, through the seam alone: a stand-in in memory that can't sleep,
// resize or export (like a dedicated machine from a pool). New rentals go to whichever provider
// isn't paused; its machine is made, kept through the export window and released at its end.
import assert from "node:assert/strict";
import { createHmac, createPublicKey, diffieHellman, generateKeyPairSync } from "node:crypto";
import { it } from "node:test";
import type { PlanId } from "../src/plans.ts";
import type {
  MachineState, ProviderAlarm, ProviderCapabilities, ProviderMachine, ProvisionRequest, ReleaseReason, SandboxProvider,
} from "../src/providers.ts";
import type { ExportManifest } from "../src/export-manifest.ts";
import { admin, boat, buy, call, clock, creem, DAY, db, deliver, hold, minuteJob, overview, setCapacity, signIn, useService } from "./http.ts";

class PoolProvider implements SandboxProvider {
  readonly id = "pool";
  capabilities: ProviderCapabilities = { sleep: false, leaseTtl: false, stoppedRefreshDays: null, resize: false, export: false };
  /** With capabilities.export: what it gives as a stopped machine's export (anything, to check it's checked). */
  manifest: unknown = null;
  async exportManifest(): Promise<ExportManifest> { return this.manifest as ExportManifest; }
  machines = new Map<string, { rental: string; plan: PlanId; state: MachineState; key: string; claim: string }>();
  released: [string, ReleaseReason][] = [];
  alarmList: ProviderAlarm[] = [];
  available(): boolean { return true; }
  async findByRental(rental: string): Promise<ProviderMachine | null> {
    const found = [...this.machines].find(([, m]) => m.rental === rental && m.state !== "gone");
    return found ? { id: found[0], state: found[1].state } : null;
  }
  async provision(request: ProvisionRequest): Promise<ProviderMachine> {
    const again = [...this.machines].find(([, m]) => m.key === request.idempotencyKey);
    if (again) return { id: again[0], state: again[1].state };
    const id = `pool_${this.machines.size + 1}`;
    this.machines.set(id, { rental: request.rentalId, plan: request.plan, state: "running", key: request.idempotencyKey, claim: request.claim });
    return { id, state: "running" };
  }
  async inspect(id: string): Promise<ProviderMachine> { return { id, state: this.machines.get(id)?.state ?? "gone" }; }
  async release(id: string, reason: ReleaseReason): Promise<void> {
    this.released.push([id, reason]);
    const machine = this.machines.get(id);
    if (machine) machine.state = "gone";
  }
  async alarms(): Promise<ProviderAlarm[]> { return this.alarmList; }
}

let pool: PoolProvider;
useService({}, true, true, () => [pool = new PoolProvider()]);

const providerOf = (holdId: string) => db().get<{ provider: string }>("SELECT provider FROM holds WHERE id = ?", holdId)?.provider;

it("with boat paused a new rental goes to the other provider, which makes it, keeps it and releases it at its end", async () => {
  await setCapacity(20);
  const paused = await admin("POST", "/providers/boat/pauses", { reason: "moving to the pool" });
  assert.equal(paused.status, 201, paused.text);
  assert.deepEqual(paused.json.providerPauses.map((p: any) => [p.provider, p.kind, p.endedAt]), [["boat", "admin", null]]);
  assert.deepEqual(paused.json.pauses, [], "a provider's pause isn't a sales pause");
  assert.equal((await admin("POST", "/providers/nowhere/pauses", { reason: "x" })).status, 404);
  assert.equal((await call("GET", "/v1/availability")).json.sales, "open");

  const token = await signIn("pool@example.com");
  const { holdId, sandboxId, subscriptionId } = await buy(token, "pro");
  assert.equal(providerOf(holdId), "pool");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-pool" } })).status, 200);
  await minuteJob();
  const [machineId, machine] = [...pool.machines][0]!;
  assert.deepEqual([pool.machines.size, machine.rental, machine.plan], [1, sandboxId, "pro"]);
  assert.equal(boat().machines.size, 0, "boat made nothing");
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "getting_ready");

  // The computer claims its rental and heartbeats: a machine that can't sleep is told never to drain.
  const guest = generateKeyPairSync("x25519");
  const computerKey = guest.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const claimed = await call("POST", `/v1/rentals/${sandboxId}/claim`, { body: { claim: machine.claim, computerKey } });
  assert.equal(claimed.status, 200, claimed.text);
  const brokerKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(claimed.json.brokerKey, "base64url")]), format: "der", type: "spki" });
  const shared = diffieHellman({ privateKey: guest.privateKey, publicKey: brokerKey }).toString("hex");
  const at = clock.now();
  const proof = createHmac("sha256", shared).update(JSON.stringify(["rental-heartbeat-v1", sandboxId, 1, at, 0, null, false, false, 0])).digest("hex");
  const beat = await call("POST", `/v1/rentals/${sandboxId}/heartbeat`, { body: { nonce: 1, at, revision: 0, deadline: null, drained: false, joined: false, demandRevision: 0, proof } });
  assert.equal(beat.status, 200, beat.text);
  assert.equal(beat.json.idleSleepSeconds, null);

  // It can't change size, so the plan stays; nothing reached Creem.
  const calls = creem().calls.length;
  const change = await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "max", billing: "monthly" } });
  assert.deepEqual([change.status, change.json.error], [409, "plan_change_unsupported"]);
  assert.equal(creem().calls.length, calls);

  // Ended: a machine that can't sleep is kept as it is through the window, then released.
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "export");
  assert.deepEqual(pool.released, []);
  clock.advance(3 * DAY);
  await minuteJob();
  assert.deepEqual(pool.released, [[machineId, "expired"]]);
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "deleted");
});

it("with every provider paused no sandbox is sold, but a grant and the licence still are; ending a pause opens sales again", async () => {
  await setCapacity(20);
  const token = await signIn("waiting@example.com");
  assert.equal((await admin("POST", "/providers/boat/pauses", { reason: "by hand" })).status, 201);
  pool.alarmList = [{ kind: "pool_empty", reason: "no machine left" }];
  await minuteJob();
  await minuteJob(); // an alarm already open isn't opened twice
  const pauses = (await overview()).providerPauses;
  assert.deepEqual(pauses.map((p: any) => [p.provider, p.kind]).sort(), [["boat", "admin"], ["pool", "pool_empty"]]);

  assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
  assert.equal((await hold(token, "starter")).json.error, "sales_paused");
  assert.equal((await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } })).status, 201);

  assert.equal((await admin("POST", "/grants", { email: "granted@example.com", plan: "starter" })).status, 201);
  const granted = await signIn("granted@example.com");
  const held = await call("POST", "/v1/holds", { token: granted, body: { plan: "starter", billing: "monthly" } });
  assert.equal(held.status, 201, held.text);
  assert.equal(providerOf(held.json.id), "boat", "a grant skips the providers' pauses, as it does the sales pause");

  pool.alarmList = [];
  const boatPause = pauses.find((p: any) => p.provider === "boat").id;
  assert.equal((await admin("POST", `/pauses/${boatPause}/end`)).status, 200);
  assert.equal((await admin("POST", `/pauses/${boatPause}/end`)).json.error, "pause_ended");
  const open = await hold(token, "starter");
  assert.equal(open.status, 201, open.text);
  assert.equal(providerOf(open.json.id), "boat");
});

it("a full refund and a revoke with erase mark the machine for erasing, under the sale's provider, before any rental row exists", async () => {
  await setCapacity(20);
  const rental = (sandboxId: string) => db().get<{ provider: string; erase_requested: number }>("SELECT provider, erase_requested FROM rentals WHERE sandbox_id = ?", sandboxId);

  // Bought from the pool while boat is paused, refunded in full before the minute job writes its rental.
  assert.equal((await admin("POST", "/providers/boat/pauses", { reason: "moving to the pool" })).status, 201);
  const token = await signIn("refunded@example.com");
  const { holdId, sandboxId, subscriptionId } = await buy(token, "pro");
  assert.equal(providerOf(holdId), "pool");
  assert.equal(rental(sandboxId), undefined);
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  assert.equal((await deliver(creem().refund(subscriptionId))).status, 200);
  assert.deepEqual({ ...rental(sandboxId) }, { provider: "pool", erase_requested: 1 });

  // A grant (placed with boat, past its pause), revoked with erase before its rental row exists.
  const grantId = (await admin("POST", "/grants", { email: "revoked@example.com", plan: "starter" })).json.id;
  const granted = await signIn("revoked@example.com");
  const held = await call("POST", "/v1/holds", { token: granted, body: { plan: "starter", billing: "monthly" } });
  assert.equal(held.status, 201, held.text);
  assert.equal(providerOf(held.json.id), "boat");
  const grantedSandbox: string = (await call("GET", "/v1/subscriptions", { token: granted })).json.subscriptions[0].sandbox.id;
  assert.equal(rental(grantedSandbox), undefined);
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`, { erase: true })).status, 200);
  assert.deepEqual({ ...rental(grantedSandbox) }, { provider: "boat", erase_requested: 1 });
});

it("another provider's export reaches the box in the same shape, checked, with nothing of the provider's own", async () => {
  await setCapacity(20);
  assert.equal((await admin("POST", "/providers/boat/pauses", { reason: "moving to the pool" })).status, 201);
  const token = await signIn("pool-export@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "pro");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-pool-export" } })).status, 200);
  await minuteJob();
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "export");
  const path = `/v1/rentals/${sandboxId}/export?format=chunks-v1`;
  assert.equal((await call("GET", path, { token })).json.error, "subscription_ended", "a provider that can't export exports nothing");

  pool.capabilities = { ...pool.capabilities, export: true };
  [...pool.machines.values()][0]!.state = "stopped";
  const sha = (letter: string) => letter.repeat(64);
  const files = [
    { name: "home.tar", size: 5, chunks: [{ size: 2, sha256: sha("a"), url: "https://files.example/1?sig=x" }, { size: 3, sha256: sha("b"), url: "https://files.example/2?sig=x" }] },
    { name: "notes.txt", size: 1, chunks: [{ size: 1, sha256: sha("c"), url: "https://files.example/3?sig=x" }] },
  ];
  pool.manifest = { format: "chunks-v1", entries: files.map((file) => ({ ...file, poolDisk: "disk-7" })), poolRegion: "eu" };
  const exported = await call("GET", path, { token });
  assert.equal(exported.status, 200, exported.text);
  assert.deepEqual(exported.json, { format: "chunks-v1", entries: files }, "only the shape's own fields");
  const released = await call("GET", `/v1/rentals/${sandboxId}/export`, { token });
  assert.deepEqual(released.json.chunks.map((c: any) => [c.generation, c.chunkIndex, c.sizeBytes]), [[0, 0, 2], [0, 1, 3], [1, 0, 1]]);

  // Anything a box would refuse, or that could reach outside the export's folder, isn't passed on.
  const broken: [string, (entries: any[]) => unknown][] = [
    ["another format", (entries) => ({ format: "chunks-v2", entries })],
    ["no files", () => ({ format: "chunks-v1", entries: [] })],
    ["a folder in a name", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], name: "../home.tar" }] })],
    ["a Windows device's name", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], name: "nul.tar" }] })],
    ["a name too long for a tar header", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], name: "a".repeat(101) }] })],
    ["a name ending in a dot", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], name: "home." }] })],
    ["the box's own README", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], name: "readme.TXT" }] })],
    ["a name twice", (entries) => ({ format: "chunks-v1", entries: [entries[0], { ...entries[1], name: "HOME.tar" }] })],
    ["a size that isn't its chunks'", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], size: 6 }] })],
    ["a file with no chunks", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[0], size: 0, chunks: [] }] })],
    ["an uppercase digest", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[1], chunks: [{ ...entries[1].chunks[0], sha256: sha("C") }] }] })],
    ["an empty chunk", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[1], size: 0, chunks: [{ ...entries[1].chunks[0], size: 0 }] }] })],
    ["a plain http link", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[1], chunks: [{ ...entries[1].chunks[0], url: "http://files.example/3" }] }] })],
    ["a link with a password", (entries) => ({ format: "chunks-v1", entries: [{ ...entries[1], chunks: [{ ...entries[1].chunks[0], url: "https://a:b@files.example/3" }] }] })],
  ];
  for (const [what, make] of broken) {
    pool.manifest = make(structuredClone(files));
    assert.notEqual((await call("GET", path, { token })).status, 200, what);
  }
});

it("only boat's own file and the list of providers name boat", async () => {
  const { readdirSync, readFileSync } = await import("node:fs");
  const src = new URL("../src/", import.meta.url);
  const naming = readdirSync(src).filter((file) => file.endsWith(".ts") && /boat/i.test(readFileSync(new URL(file, src), "utf8")));
  assert.deepEqual(naming.sort(), ["adapters.ts", "boat.ts"]);
});
