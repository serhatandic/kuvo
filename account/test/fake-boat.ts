// Local HTTP stand-in for Boat's documented lifecycle endpoints. Time and failures are controlled
// by the scenario; no provider credentials or network calls outside loopback.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

export class FakeBoat {
  readonly machines = new Map<string, any>();
  readonly calls: { method: string; path: string; body: any }[] = [];
  readonly key = "boat_test_not_a_real_key";
  base = "";
  loseCreate = false;
  hideMachines = false;
  private resumeGate: { arrived:()=>void; release:Promise<void> } | null = null;
  pauseNextResume() {
    let arrived!:()=>void, release!:()=>void;
    const received=new Promise<void>(resolve=>{arrived=resolve;});
    this.resumeGate={arrived,release:new Promise<void>(resolve=>{release=resolve;})};
    return {received,release};
  }
  limits = { canStart: true, activeSandboxes: 0, maxActiveSandboxes: 100,
    wallet: { balanceDollars: 1000 }, planIncluded: { vmHoursRemaining: 0 },
    starts: { minute: { limit: 10, used: 0 }, hour: { limit: 50, used: 0 }, day: { limit: 150, used: 0 } } };
  private server = createServer(async (req, res) => {
    assert.equal(req.headers.authorization, `Bearer ${this.key}`);
    const url = new URL(req.url!, "http://localhost");
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString() || "null");
    const method = req.method!;
    this.calls.push({ method, path: url.pathname, body });
    const reply = (status: number, data: object) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify({ ok: status < 400, ...data })); };
    if (url.pathname === "/limits" && method === "GET") return reply(200, this.limits);
    if (url.pathname === "/sandboxes" && method === "GET") {
      const label = url.searchParams.get("label")?.split("=")[1];
      return reply(200, { sandboxes: (this.hideMachines ? [] : [...this.machines.values()]).filter(m => m.labels["kuvo-rental"] === label) });
    }
    if (url.pathname === "/sandboxes" && method === "POST") {
      assert.equal(req.headers["idempotency-key"], body.labels["kuvo-rental"]);
      assert.equal(body.noEnv, true);
      assert.equal(body.visibility, "private");
      assert.deepEqual(body.network, { mode: "allow", allow: ["broker.test"], inbound: "boat-only" });
      const id = `bx_${this.machines.size + 1}`;
      const machine = { id, state: "ready", ...body };
      this.machines.set(id, machine);
      if (this.loseCreate) { this.loseCreate = false; return req.socket.destroy(); }
      return reply(202, { sandbox: machine });
    }
    const [, resource, id, action] = url.pathname.split("/");
    if (resource === "snapshots" && action === "download") {
      const sandboxId = id!.replace("snapshot-", "");
      if (!this.machines.has(sandboxId)) return reply(404, {});
      return reply(200, { type: "snapshot.download", snapshotId: id, sandboxId, expiresInSeconds: 3600,
        chunks: [{ signedUrl: "https://export.test/chunk", generation: 0, chunkIndex: 0 }] });
    }
    const machine = this.machines.get(id!);
    if (!machine) return reply(404, {});
    if (method === "GET" && action === "snapshots") return reply(200, { snapshot: { id: `snapshot-${id}`, sandboxId: id, status: "completed" } });
    if (method === "GET") return reply(200, { sandbox: machine });
    if (method === "DELETE") { this.machines.delete(id!); return reply(200, {}); }
    if (method === "PATCH") { machine.ttlSeconds = body.ttlSeconds; return reply(200, { sandbox: machine }); }
    if (method === "POST" && action === "stop") { machine.state = "archived"; return reply(202, {}); }
    if (method === "POST" && action === "resume") {
      assert.equal(machine.state, "archived"); machine.state = "ready"; machine.ttlSeconds = body.ttlSeconds;
      const gate=this.resumeGate; this.resumeGate=null;
      if(gate){gate.arrived();await gate.release;}
      return reply(202, { sandbox: machine });
    }
    return reply(400, {});
  });
  async start() {
    await new Promise<void>(resolve => this.server.listen(0, "127.0.0.1", resolve));
    this.base = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }
  async stop() { await new Promise<void>(resolve => this.server.close(() => resolve())); }
}
