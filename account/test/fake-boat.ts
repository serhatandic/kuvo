// Local HTTP stand-in for Boat's documented lifecycle endpoints. Time and failures are controlled
// by the scenario; no provider credentials or network calls outside loopback.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { createHash } from "node:crypto";
import { zstdCompressSync } from "node:zlib";

export class FakeBoat {
  readonly machines = new Map<string, any>();
  readonly calls: { method: string; path: string; body: any }[] = [];
  readonly key = "boat_test_not_a_real_key";
  readonly exportBytes = zstdCompressSync(Buffer.alloc(1024)); // Empty synthetic tar; never customer data.
  exportBadDigest = false;
  exportWrongHost = false;
  exportMissingBase = false;
  base = "";
  loseCreate = false;
  hideMachines = false;
  private resumeGate: { arrived:()=>void; release:Promise<void> } | null = null;
  private stopGate: { arrived:()=>void; release:Promise<void> } | null = null;
  pauseNextStop() {
    let arrived!:()=>void, release!:()=>void;
    const received=new Promise<void>(resolve=>{arrived=resolve;});
    this.stopGate={arrived,release:new Promise<void>(resolve=>{release=resolve;})};
    return {received,release};
  }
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
    const url = new URL(req.url!, "http://localhost");
    if (url.pathname.startsWith("/export-chunks/")) {
      assert.equal(req.headers.authorization, undefined, "no provider bearer goes to object storage");
      if (url.searchParams.get("sig") !== "fixture") return res.writeHead(403).end();
      const index = Number(url.pathname.split("/").at(-1));
      const half = Math.floor(this.exportBytes.length / 2);
      const bytes = index === 0 ? this.exportBytes.subarray(0,half) : index === 1 ? this.exportBytes.subarray(half) : null;
      if (!bytes) return res.writeHead(404).end();
      return res.writeHead(200,{"content-length":bytes.length}).end(bytes);
    }
    assert.equal(req.headers.authorization, `Bearer ${this.key}`);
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
      const half = Math.floor(this.exportBytes.length / 2);
      const generation=this.exportMissingBase?1:0;
      const chunks = [this.exportBytes.subarray(0,half),this.exportBytes.subarray(half)].map((bytes,index)=>({
        snapshotId:id,generation,chunkIndex:index,sizeBytes:bytes.length,
        sha256:this.exportBadDigest ? "0".repeat(64) : createHash("sha256").update(bytes).digest("hex"),
        signedUrl:`${this.exportWrongHost ? "https://wrong.test" : this.base}/export-chunks/${index}?sig=fixture`,
      }));
      return reply(200, { type: "snapshot.download", snapshotId: id, sandboxId, generation, expiresInSeconds: 3600, chunks, inventory:null });
    }
    const machine = this.machines.get(id!);
    if (!machine) return reply(404, {});
    if (method === "GET" && action === "snapshots") return reply(200, { snapshot: { id: `snapshot-${id}`, sandboxId: id, status: "completed" } });
    if (method === "GET") return reply(200, { sandbox: machine });
    if (method === "DELETE") { this.machines.delete(id!); return reply(200, {}); }
    if (method === "PATCH") { machine.ttlSeconds = body.ttlSeconds; return reply(200, { sandbox: machine }); }
    if (method === "POST" && action === "stop") {
      const gate=this.stopGate; this.stopGate=null;
      if(gate){gate.arrived();await gate.release;}
      machine.state = "archived"; return reply(202, {});
    }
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
