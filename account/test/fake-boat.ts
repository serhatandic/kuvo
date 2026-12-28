// Local HTTP stand-in for boat.dev's documented lifecycle API, answering with the recorded shapes
// in boat-samples/. Time and failures are controlled by the scenario; no provider credentials or
// network calls outside loopback.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { createCipheriv, createHash, randomBytes } from "node:crypto";
import { zstdCompressSync } from "node:zlib";

const sample = (name: string) => JSON.parse(readFileSync(new URL(`./boat-samples/${name}.json`, import.meta.url), "utf8"));

/**
 * A sandbox from the image: its firewall service's states second by second (the last one stays), and
 * whether each of the check's other steps is as it should be.
 */
const AS_BUILT = {
  // As measured on boat: the image's services start some seconds after the setup script.
  firewall: ["inactive", "inactive", "activating", "activating", "activating", "active"],
  enabled: true, clean: true, installs: true, version: "", selftest: true,
};

/** Runs the check's own script against stand-ins for that sandbox's commands, and gives its exit code. */
function runCheck(script: string, built: string, image: typeof AS_BUILT): Promise<number> {
  const root = mkdtempSync(join(tmpdir(), "kuvo-check-"));
  const [bin, home, media] = [join(root, "bin"), join(root, "home/kuvo"), join(root, "opt/kuvo-rental/media")];
  for (const folder of [bin, home, media]) mkdirSync(folder, { recursive: true });
  const program = (path: string, body: string) => { writeFileSync(path, `#!/bin/bash\n${body}\n`); chmodSync(path, 0o700); };
  const version = image.version || /^echo "kuvo rental template ready: (.+)"$/m.exec(built)![1];
  if (!image.clean) mkdirSync(join(home, ".kuvo-code"));
  writeFileSync(join(root, "seconds"), "0");
  program(join(bin, "sleep"), `echo $(($(cat ${root}/seconds) + $1)) > ${root}/seconds`);
  program(join(bin, "systemctl"), `states=(${image.firewall.join(" ")})
case "$*" in
"is-enabled --quiet kuvo-rental.service") ${image.enabled ? "exit 0" : "exit 1"} ;;
"is-active --quiet kuvo-firewall.service" | "is-active kuvo-firewall.service") ;;
*) exit 2 ;;
esac
second=$(cat ${root}/seconds)
[ "$second" -lt "\${#states[@]}" ] || second=$((\${#states[@]} - 1))
[[ "$*" == *--quiet* ]] || echo "\${states[$second]}"
[ "\${states[$second]}" = active ] || exit 3`);
  // As root or as kuvo, on this folder's paths. What it runs as kuvo comes after \`timeout <seconds>\`.
  program(join(bin, "sudo"), `if [ "$1" = -H ]; then while [ "$1" != timeout ]; do shift; done; shift 2; fi
args=()
for arg in "$@"; do case "$arg" in /home/kuvo* | /opt/kuvo-rental*) arg="${root}$arg" ;; esac; args+=("$arg"); done
exec "\${args[@]}"`);
  program(join(media, "kuvo-install-bin"), `[ "$*" = "install-linux hold ${media} .kuvo-code" ] || exit 64
${image.installs ? "" : "exit 1"}
mkdir -p "${home}/.kuvo-code/versions/${version}-0"
ln -s "versions/${version}-0" "${home}/.kuvo-code/bin"
printf '#!/bin/bash\n[ "$*" = selftest ] && exit ${image.selftest ? 0 : 1}\nexit 64\n' > "${home}/.kuvo-code/bin/kuvo-box"
chmod 700 "${home}/.kuvo-code/bin/kuvo-box"`);
  writeFileSync(join(root, "check.sh"), script);
  return new Promise((resolve) => execFile("bash", [join(root, "check.sh")], { env: { PATH: `${bin}:${process.env.PATH}` }, timeout: 20_000 }, (error) => {
    rmSync(root, { recursive: true, force: true });
    resolve(error ? (typeof error.code === "number" ? error.code : 137) : 0);
  }));
}

export class FakeBoat {
  readonly machines = new Map<string, any>();
  readonly saved = new Map<string, any>();
  readonly calls: { method: string; path: string; body: any; headers: Record<string, string | string[] | undefined> }[] = [];
  /** The service's sandbox key: sandbox calls only, refused on the account's reads (as boat's scoped keys are). */
  readonly key = "boat_test_not_a_real_key";
  /** The account key: the account's reads only (`/limits`, `/me`, `/api-keys`), refused on sandbox calls. */
  readonly accountKey = "boat_account_test_not_a_real_key";
  /** What the account's list of keys says the sandbox key may do; null: the key isn't listed. */
  keyActions: string[] | null = ["sandbox.create", "sandbox.read", "network.write"];
  readonly exportBytes = zstdCompressSync(Buffer.alloc(1024)); // Empty synthetic tar; never customer data.
  /** What a create must send as its network: inbound only from boat unless set otherwise (none: boat's default, open both ways). */
  expectNetwork: object | undefined = { mode: "open", inbound: "boat-only" };
  /** The stand-in, like storage, keeps a frame unchanged for a refresh of its signed URL. */
  exportSealed = false;
  exportMissingKey = false;
  exportUnknownPath = false;
  staleInventory = false;
  staleInventoryLink = false;
  inventoryNotReady = 0;
  exportInventory: Record<string, { from: number; size: number }> = {};
  #inventory = Buffer.alloc(0);
  exportLayers: Buffer[] = [];
  #keys = new Map<string, Buffer>();
  #frames = new Map<string, Buffer>();
  #seal(snapshotId: string, index: number, bytes: Buffer): Buffer {
    const path = snapshotId + "/" + index;
    const known = this.#frames.get(path);
    if (known) return known;
    const key = this.#keys.get(snapshotId) ?? randomBytes(32);
    this.#keys.set(snapshotId, key);
    const half = Math.floor(bytes.length / 2);
    const frame = Buffer.concat([bytes.subarray(0, half), bytes.subarray(half)]
      .map(part => this.#frame(snapshotId, key, part)));
    this.#frames.set(path, frame);
    return frame;
  }
  #frame(snapshotId: string, key: Buffer, bytes: Buffer): Buffer {
    const nonce = randomBytes(12);
    const cipher = createCipheriv("aes-256-gcm", key, nonce);
    cipher.setAAD(Buffer.from("snapshot-frame:" + snapshotId));
    const header = Buffer.alloc(11);
    header.write("ASCENC1");
    header.writeUInt32LE(bytes.length + 16, 7);
    return Buffer.concat([header, nonce, cipher.update(bytes), cipher.final(), cipher.getAuthTag()]);
  }
  exportBadDigest = false;
  /** Each chunk may come from a different bucket. Defaults to this stand-in. */
  exportChunkOrigins: string[] = [];
  exportMissingBase = false;
  /** boat may give a chunk with no digest (its schema allows null). */
  exportNullDigest = false;
  /** Generations in the snapshot's chain, base included. */
  exportGenerations = 1;
  /** The newest generation's chunks name another snapshot than the one asked for. */
  exportStaleNewest = false;
  base = "";
  loseCreate = false;
  /** The create commits, but the response describes a different machine. */
  wrongCreateReply = false;
  refuseAfterCreate = false;
  hideMachines = false;
  conflictingCursor = false;
  omitListLabels = false;
  /** Sandboxes per list page (boat's default is 100, at most 200). */
  pageSize = 200;
  /** The next call to a path starting with `prefix` fails with boat's error body. */
  failNext: { prefix: string; status: number; code: string; retryAfter?: number } | null = null;
  /** The next rental create is refused with this code (nothing made). */
  refuseCreate: string | null = null;
  /** Paths the key may not read (no `account.read`): boat answers 403 api_key_action_forbidden. */
  readonly forbidden = new Set<string>();
  /** The account key was deleted or replaced: boat answers every call with it 401 unauthorized. */
  accountKeyDeleted = false;
  /** Every rental create is refused so (nothing made) until it's cleared, as for a key without a scope. */
  refuseCreates: { status: number; code: string; message?: string; details?: object; retryAfter?: number } | null = null;
  /** Resumes as boat's live API does: 202 "resuming", the machine reading "resuming" until `finishResumes()`. */
  slowResumes = false;
  finishResumes() { for (const machine of this.machines.values()) if (machine.state === "resuming") machine.state = "ready"; }
  /** How a template build's setup script ends. */
  setupResult: "done" | "failed" | "running" = "done";
  /** What the check on a sandbox from the new image meets there; `checkResult` "done" runs it (`runCheck`). */
  image = { ...AS_BUILT };
  /** How the check on a sandbox started from the new image ends. */
  checkResult: "done" | "failed" | "running" = "done";
  /** Images whose next save fails: the name keeps the image it had. */
  readonly failSaves = new Set<string>();
  /** Saves under this name stay under way until `finishSaves()`. */
  holdSave = "";
  finishSaves() { this.holdSave = ""; }
  /** Once a save under this name is asked for, boat says nothing of saved images until it's cleared. */
  silentAfterSave = "";
  private silent = false;
  speak() { this.silentAfterSave = ""; this.silent = false; }
  /** The state a build's sandbox ends in instead of running, or instead of archiving when it's stopped. */
  buildState = ""; stopState = "";
  /** boat refuses to delete sandboxes. */
  keepSandboxes = false;
  /** A 202 with the machine and its snapshot still there, as while removal is pending. */
  holdDeletes = false;
  /** This image goes as soon as a build has cleared up. */
  loseAfterClear = "";
  asBuilt() { this.image = { ...AS_BUILT }; }
  private made = 0;
  private createGate: { arrived: () => void; release: Promise<void> } | null = null;
  pauseNextCreate() {
    let arrived!: () => void, release!: () => void;
    const received = new Promise<void>(resolve => { arrived = resolve; });
    this.createGate = { arrived, release: new Promise<void>(resolve => { release = resolve; }) };
    return { received, release };
  }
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
  limits = sample("limits.200");
  private server = createServer(async (req, res) => {
    const url = new URL(req.url!, "http://localhost");
    if (/^\/chains\/chain_0\/inventory-\d+\.json\.zst$/.test(url.pathname)) {
      assert.equal(req.headers.authorization, undefined);
      return res.writeHead(200, {"content-length": this.#inventory.length}).end(this.#inventory);
    }
    if (url.pathname.startsWith("/export-chunks/")) {
      assert.equal(req.headers.authorization, undefined, "no provider bearer goes to object storage");
      if (url.searchParams.get("sig") !== "fixture") return res.writeHead(403).end();
      const frame = this.#frames.get(url.pathname.slice("/export-chunks/".length));
      if (frame) return res.writeHead(200,{"content-length":frame.length}).end(frame);
      const index = Number(url.pathname.split("/").at(-1));
      const half = Math.floor(this.exportBytes.length / 2);
      const bytes = index === 0 ? this.exportBytes.subarray(0,half) : index === 1 ? this.exportBytes.subarray(half) : null;
      if (!bytes) return res.writeHead(404).end();
      return res.writeHead(200,{"content-length":bytes.length}).end(bytes);
    }
    const reply = (status: number, data: object) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(data)); };
    const fail = (status: number, code: string, retryAfter?: number, message = code, details: object = {}) => {
      const body = { ...sample("error"), status, code, message, error: { code, message, status, details } };
      if (retryAfter === undefined) delete body.retryAfterSeconds; else body.retryAfterSeconds = retryAfter;
      res.writeHead(status, { "content-type": "application/json", ...(retryAfter === undefined ? {} : { "retry-after": String(retryAfter) }) });
      res.end(JSON.stringify(body));
    };
    const keyed = [this.key, this.accountKey].find((key) => req.headers.authorization === `Bearer ${key}`);
    if (keyed === undefined || (keyed === this.accountKey && this.accountKeyDeleted)) return fail(401, "unauthorized");
    // Each key may make only its own calls; boat refuses the rest without naming the action.
    const accountRead = ["/limits", "/me", "/api-keys"].includes(url.pathname);
    if ((keyed === this.accountKey) !== accountRead) return fail(403, "api_key_action_forbidden", undefined, "The action is not on the key.");
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString() || "null");
    const method = req.method!;
    this.calls.push({ method, path: url.pathname, body, headers: req.headers });
    if (this.failNext && url.pathname.startsWith(this.failNext.prefix)) {
      const { status, code, retryAfter } = this.failNext; this.failNext = null;
      return fail(status, code, retryAfter);
    }
    const shown = (machine: any) => ({ ...sample("sandbox"), ...machine });
    if (this.forbidden.has(url.pathname)) return fail(403, "api_key_action_forbidden", undefined, "The action is not on the key.");
    if (url.pathname === "/limits" && method === "GET") return reply(200, this.limits);
    if (url.pathname === "/me" && method === "GET") return reply(200, { ok: true, type: "user", user: { id: "usr_test", login: "kuvo-test" } });
    if (url.pathname === "/api-keys" && method === "GET") {
      const listed = (key: string, id: string, actions: string[]) => ({ id, name: id, keyPrefix: key.slice(0, 9), keyLastFour: key.slice(-4), scope: { actions } });
      return reply(200, { ok: true, type: "api_keys", apiKeys: [
        listed(this.accountKey, "key_account", ["account.read"]),
        ...(this.keyActions ? [listed(this.key, "key_sandboxes", this.keyActions)] : []),
      ] });
    }
    if (url.pathname === "/sandboxes" && method === "GET") {
      for (const name of url.searchParams.keys()) if (!["label", "limit", "cursor", "state", "name"].includes(name)) return fail(400, "invalid_query");
      const label = url.searchParams.get("label");
      const [key, value] = label ? [label.slice(0, label.indexOf("=")), label.slice(label.indexOf("=") + 1)] : [null, null];
      const all = (this.hideMachines ? [] : [...this.machines.values()]).filter((m) => key === null || m.labels?.[key] === value);
      const from = Number(url.searchParams.get("cursor") ?? 0);
      const page = all.slice(from, from + this.pageSize);
      const more = from + this.pageSize < all.length;
      return reply(200, { ...sample("list-sandboxes.200"), sandboxes: page.map(m => this.omitListLabels ? { ...shown(m), labels: {} } : shown(m)), pageInfo: { nextCursor: more ? String(from + this.pageSize) : null, hasMore: more && !this.conflictingCursor, limit: this.pageSize } });
    }
    if (url.pathname === "/sandboxes" && method === "POST") {
      const id = `bx_${++this.made}`;
      if (body.labels?.["kuvo-template-build"] !== undefined) {
        // A template build: an ordinary sandbox whose setup script runs once after it's ready.
        if (body.from !== undefined && !this.saved.get(body.from)?.starts) return fail(404, "snapshot_not_found");
        const result = body.from === undefined ? this.setupResult : this.checkResult;
        const machine = { id, state: this.buildState || "ready", ...body, setupStatus: this.buildState ? "running" : result, ...(result === "failed" ? { setupError: "exit 1" } : {}) };
        if (this.loseCreate) {
          // It's made all the same, a little after the connection went.
          this.loseCreate = false;
          setTimeout(() => this.machines.set(id, machine), 40);
          return void req.socket.destroy();
        }
        this.machines.set(id, machine);
        if (body.from !== undefined && machine.setupStatus === "done") {
          machine.setupStatus = "running";
          void runCheck(body.setupScript, this.saved.get(body.from).script, this.image).then((code) => Object.assign(machine, code ? { setupStatus: "failed", setupError: `exit code ${code}` } : { setupStatus: "done" }));
        }
        return reply(202, { ...sample("create-sandbox.202"), ttlSeconds: body.ttlSeconds, sandbox: shown(machine) });
      }
      assert.ok(String(req.headers["idempotency-key"]).startsWith(`${body.labels["kuvo-rental"]}.`));
      assert.equal(body.env, undefined, "the claim goes only in the file");
      assert.equal(body.noEnv, true);
      assert.equal(body.monitoring, false);
      assert.equal(body.visibility, undefined, "visibility is for organization sandboxes only");
      assert.deepEqual(body.network, this.expectNetwork);
      assert.deepEqual(body.files.map((f: any) => f.path), ["/tmp/kuvo-rental.env"]);
      assert.equal(typeof body.from, "string", "a rental starts from the saved image");
      assert.equal(body.setupScript, undefined, "and runs no setup of its own");
      assert.ok(body.files.reduce((n: number, f: any) => n + Buffer.byteLength(f.content), 0) <= 256 * 1024, "boat's limit on files at create");
      if (this.createGate) {
        const gate = this.createGate;
        this.createGate = null;
        gate.arrived();
        await gate.release;
      }
      if (this.refuseCreate) { const code = this.refuseCreate; this.refuseCreate = null; return fail(400, code); }
      if (this.refuseCreates) { const { status, code, retryAfter, message, details } = this.refuseCreates; return fail(status, code, retryAfter, message, details); }
      // What the guest reads from its file, kept as `env` for the scenarios.
      const env = Object.fromEntries(body.files[0].content.trim().split("\n").map((line: string) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]));
      const machine = { id, state: "provisioning", ...body, env, setupStatus: null };
      this.machines.set(id, machine);
      if (this.refuseAfterCreate) { this.refuseAfterCreate = false; return fail(402, "billing_required"); }
      if (this.loseCreate) { this.loseCreate = false; return req.socket.destroy(); }
      if (this.wrongCreateReply) return reply(202, { ...sample("create-sandbox.202"), sandbox: sample("sandbox") });
      return reply(202, { ...sample("create-sandbox.202"), ttlSeconds: body.ttlSeconds, sandbox: shown(machine) });
    }
    if (url.pathname === "/saved-snapshots" && method === "POST") {
      const source = this.machines.get(body.sandboxId);
      if (!source) return fail(404, "not_found");
      assert.match(body.name, /^[a-z0-9][a-z0-9-]{0,62}$/);
      const saved = { ...sample("saved-snapshot"), name: body.name, sourceSandboxId: source.id, type: source.type, status: "saving", script: source.setupScript, starts: this.saved.get(body.name)?.starts };
      this.saved.set(body.name, saved);
      if (this.silentAfterSave === body.name) this.silent = true;
      return reply(202, { ok: true, type: "snapshot.saved.saving", status: "saving", snapshot: saved });
    }
    const [, resource, id, action] = url.pathname.split("/");
    if (resource === "saved-snapshots" && this.silent) return fail(503, "unavailable");
    if (resource === "saved-snapshots" && method === "DELETE") {
      if (this.loseAfterClear) this.saved.delete(this.loseAfterClear);
      if (!this.saved.has(id!)) return fail(404, "snapshot_not_found");
      if (this.saved.get(id!).status === "saving") { this.saved.get(id!).status = "ready"; return fail(409, "save_in_progress"); }
      this.saved.delete(id!);
      return reply(200, { ok: true, type: "snapshot.saved.deleted" });
    }
    if (resource === "saved-snapshots" && method === "GET") {
      const saved = this.saved.get(id!);
      if (!saved) return fail(404, "snapshot_not_found");
      // `starts` is the builder whose disk a sandbox made from this name gets: a new save's only once it's ready.
      const shownSaved = { ...saved };
      if (saved.status === "saving" && this.holdSave !== id) {
        saved.status = this.failSaves.delete(id!) ? "failed" : "ready";
        if (saved.status === "ready") saved.starts = saved.sourceSandboxId;
      }
      return reply(200, { ok: true, type: "snapshot.saved.info", snapshot: shownSaved });
    }
    if (resource === "snapshots" && action === "download") {
      const sandboxId = id!.replace("snapshot-", "");
      if (!this.machines.has(sandboxId)) return fail(404, "not_found");
      const last = (this.exportLayers.length || this.exportGenerations) - 1;
      const snapshotDeks: Record<string, string> = {};
      const files: Record<string, object> = {};
      // Newest first, chunks independently sealed. No secret is read from a fixture file.
      const chunks = Array.from({ length: last + 1 }, (_, g) => g).filter(g => !(this.exportMissingBase && !g)).reverse()
        .flatMap(generation => {
          const snapshotId = generation === last && !this.exportStaleNewest ? id! : `${id}-${generation}`;
          // A clone of the image has new snapshot IDs, but its stored base objects
          // still use their original identities, both for encryption and inventory.
          const source = generation < Math.min(3, last) ? "image-" + generation : snapshotId;
          for (const [path, {from, size}] of Object.entries(this.exportInventory)) {
            if (from === generation) files[path] = { kind: "file", size, mode: 384, uid: 1000, gid: 1000, mtime: 1, snapshotId: source };
          }
          const layer = this.exportLayers[generation] ?? this.exportBytes;
          const half = Math.floor(layer.length / 2);
          return [layer.subarray(0,half), layer.subarray(half)].map((part, chunkIndex) => {
            const bytes = this.exportSealed ? this.#seal(source, chunkIndex, part) : part;
            if (this.exportSealed && !(this.exportMissingKey && !generation)) snapshotDeks[source] = this.#keys.get(source)!.toString("base64");
            const name = this.exportSealed || this.exportLayers.length ? source + "/" + chunkIndex : String(chunkIndex);
            if (!this.exportSealed && this.exportLayers.length) this.#frames.set(name, part);
            return { snapshotId, generation, chunkIndex, r2Key: this.exportUnknownPath ? "unknown" : `disks/chains/chain/snapshots/${source}/data/chunks/${chunkIndex}`, sizeBytes: bytes.length,
              sha256: this.exportNullDigest ? null : this.exportBadDigest ? "0".repeat(64) : createHash("sha256").update(bytes).digest("hex"),
              signedUrl: `${this.exportChunkOrigins[chunkIndex] ?? this.base}/export-chunks/${name}?sig=fixture` };
          });
        });
      this.#inventory = zstdCompressSync(Buffer.from(JSON.stringify({files})));
      return reply(200, { ...sample("snapshot-download.200"), snapshotId: id, sandboxId, generation: last, kind: last ? "incremental" : "base", chunks,
        snapshotDeks: this.exportSealed ? snapshotDeks : undefined,
        inventory: this.inventoryNotReady > 0 && this.inventoryNotReady-- ? null : { r2Key: `chains/chain_0/inventory-${this.staleInventory ? 0 : last}.json.zst`, signedUrl: `${this.exportChunkOrigins[0] ?? this.base}/chains/chain_0/inventory-${this.staleInventoryLink ? 0 : last}.json.zst?sig=fixture` } });
    }
    if (resource !== "sandboxes") return fail(404, "not_found");
    const machine = this.machines.get(id!);
    if (!machine) return fail(404, "not_found");
    if (method === "GET" && action === "snapshots") {
      const latest = sample("latest-snapshot.200");
      const generation = (this.exportLayers.length || this.exportGenerations) - 1;
      return reply(200, { ...latest, snapshot: { ...latest.snapshot, generation, kind: generation ? "incremental" : "base", id: `snapshot-${id}`, sandboxId: id } });
    }
    if (method === "GET" && action === undefined) {
      // A new machine is ready by the time anyone looks again.
      if (machine.state === "provisioning") machine.state = "ready";
      return reply(200, { ...sample("get-sandbox.200"), sandbox: shown(machine) });
    }
    if (method === "DELETE" && action === undefined) {
      if (req.headers["x-ascii-confirm-delete"] !== id) return fail(409, "confirm_delete_mismatch");
      if (this.keepSandboxes) return fail(409, "sandbox_busy");
      // The worst boat could do: without the disk it's saving, the name has no image at all.
      for (const [name, image] of this.saved) if (image.status === "saving" && image.sourceSandboxId === id) this.saved.delete(name);
      if (!this.holdDeletes) this.machines.delete(id!);
      const operation = sample("delete-sandbox.202");
      return reply(202, { ...operation, operation: { ...operation.operation, targetId: id } });
    }
    if (method === "PATCH" && action === undefined) { machine.ttlSeconds = body.ttlSeconds; return reply(200, { ...sample("update-sandbox.200"), sandbox: shown(machine) }); }
    if (method === "POST" && action === "stop") {
      const gate=this.stopGate; this.stopGate=null;
      if(gate){gate.arrived();await gate.release;}
      const already = machine.state === "archived";
      machine.state = this.stopState || "archived";
      return reply(already ? 200 : 202, { ...sample("stop-sandbox.202"), id, status: "archived", sandbox: shown(machine) });
    }
    if (method === "POST" && action === "resume") {
      assert.equal(machine.state, "archived"); machine.state = this.slowResumes ? "resuming" : "ready"; machine.ttlSeconds = body.ttlSeconds;
      const gate=this.resumeGate; this.resumeGate=null;
      if(gate){gate.arrived();await gate.release;}
      return reply(202, { ...sample("resume-sandbox.202"), id, sandbox: shown(machine) });
    }
    return fail(400, "invalid_request");
  });
  async start() {
    await new Promise<void>(resolve => this.server.listen(0, "127.0.0.1", resolve));
    this.base = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }
  async stop() { await new Promise<void>(resolve => this.server.close(() => resolve())); }
}
