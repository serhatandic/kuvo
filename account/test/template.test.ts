// The template build (boat-template/build.mjs) against the boat stand-in, with a release feed
// signed by a key of the scenario's own (accepted only for a loopback stand-in).
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, beforeEach, describe, it } from "node:test";
import { checkRentalAgents } from "./rental-agents.ts";
import { FakeBoat } from "./fake-boat.ts";

const SCRIPT = new URL("../boat-template/build.mjs", import.meta.url).pathname;
const PACK = Buffer.from("not a real pack");
const PACK_URL = "https://github.com/serhatandic/kuvo/releases/download/v1.2.3/box-1.2.3-x86_64-unknown-linux-musl.tar.gz";

function feed(folder: string, signer = generateKeyPairSync("ed25519"), pack = PACK, url = PACK_URL) {
  const sha256 = createHash("sha256").update(pack).digest("hex");
  // As scripts/sign-box.mjs signs a Rust release: each target's pack, and the compatibility pack.
  const manifest = Buffer.from(JSON.stringify({ kuvo: "box/1", launch: "rust", version: "1.2.3", spreads: true,
    pack: { url: url.replace(/-x86_64-unknown-linux-musl/, ""), sha256, size: pack.length },
    packs: { "x86_64-unknown-linux-musl": { url, sha256, size: pack.length } } }));
  const key = signer.publicKey.export({ format: "der", type: "spki" }).subarray(-32);
  const file = join(folder, "boxes.json");
  writeFileSync(file, JSON.stringify({ manifest: manifest.toString("base64"), signature: sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), signer.privateKey).toString("base64"), key: key.toString("base64url") }));
  return { file, key: key.toString("base64") };
}

function build(env: Record<string, string>, args: string[]): Promise<{ code: number | null; out: string; err: string }> {
  return new Promise((resolve) => {
    // Only what the script needs: nothing from the shell running the test.
    const child = spawn(process.execPath, [SCRIPT, ...args], { env: { PATH: process.env.PATH ?? "", ...env }, stdio: ["ignore", "pipe", "pipe"] });
    let out = "", err = "";
    child.stdout.on("data", (c) => { out += c; });
    child.stderr.on("data", (c) => { err += c; });
    const timer = setTimeout(() => { if (child.pid) process.kill(child.pid, "SIGTERM"); }, 60_000);
    child.on("exit", (code) => { clearTimeout(timer); resolve({ code, out, err }); });
  });
}

describe("template build", () => {
  const boat = new FakeBoat();
  let folder = "";
  before(() => boat.start());
  after(() => boat.stop());
  beforeEach(() => {
    folder = mkdtempSync(join(tmpdir(), "kuvo-template-test-"));
    boat.machines.clear(); boat.saved.clear(); boat.calls.length = 0; boat.setupResult = "done"; boat.setupWaitsFor = null;
  });
  const env = (key: string) => ({ HOME: folder, BOAT_API_BASE: boat.base, BOAT_BUILD_KEY: boat.key, KUVO_TEST_TEMPLATE_KEY: key, KUVO_TEST_TEMPLATE_POLL_MS: "10" });

  it("checks the release, builds on a builder with no secrets, saves the template and deletes the builder", async () => {
    try {
      const { file, key } = feed(folder);
      const run = await build(env(key), ["--feed", file, "--name", "kuvo-test"]);
      assert.equal(run.code, 0, run.err);
      assert.match(run.out, /Template kuvo-test is ready with Kuvo 1\.2\.3/);
      assert.equal(boat.saved.get("kuvo-test")?.status, "ready");
      assert.equal(boat.machines.size, 0, "the builder is deleted");
      const create = boat.calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
      assert.equal(create.body.noEnv, true);
      assert.equal(create.body.from, undefined);
      const script: string = create.body.setupScript;
      checkRentalAgents(script);
      assert.ok(script.includes(createHash("sha256").update(PACK).digest("hex")));
      assert.ok(script.includes(PACK_URL));
      assert.ok(script.includes("Environment=KUVO_RENTAL_CGROUP_CONFINED=1"));
      assert.ok(script.includes("install-linux hold"));
      assert.equal(script.includes(boat.key), false, "the build key never goes into the template");
      assert.equal(/KUVO_RENTAL_CLAIM=|kuvo-1-|token/i.test(script), false, "no claim, invitation or sign-in in the template");
      // Kuvo runs as `kuvo`, made without general sudo; boat's own `user` home is closed to it.
      assert.match(script, /useradd --create-home --shell \/bin\/bash --user-group kuvo/);
      assert.match(script, /chmod 0700 \/home\/user/);
      assert.doesNotMatch(script, /usermod[^\n]*-aG|adduser kuvo sudo/);
      assert.deepEqual(script.split("\n").filter(line => line.startsWith("kuvo ALL=")),
        ["kuvo ALL=(root) NOPASSWD: /usr/local/bin/kuvo-install"]);
      assert.match(script, /^User=kuvo$/m);
      assert.match(script, /^Environment=KUVO_HOME=\/home\/kuvo\/\.kuvo-code$/m);
      assert.equal(/^User=user$/m.test(script), false);
      // The outbound rules: installed, checked on the builder, enabled for every boot, and needed by Kuvo's service.
      const rules = readFileSync(new URL("../boat-template/firewall.nft", import.meta.url), "utf8");
      assert.ok(script.includes(rules.trimEnd()), "the rules go in as they are");
      assert.match(script, /nft -c -f \/opt\/kuvo-rental\/firewall\.nft/);
      assert.match(script, /systemctl enable kuvo-firewall\.service kuvo-rental\.service/);
      assert.match(script, /^Requires=kuvo-firewall\.service$/m);
      assert.match(script, /^ExecStartPre=\+\/usr\/sbin\/nft -f \/opt\/kuvo-rental\/firewall\.nft$/m, "Kuvo's start applies them again");
      // The packages: nftables for the rules, then the baseline the owner confirms.
      const install = script.split("\n").find((line) => line.includes("apt-get install"))!;
      for (const name of ["nftables", "git", "curl", "ca-certificates", "build-essential", "pkg-config", "libssl-dev", "unzip", "xz-utils"]) {
        assert.ok(install.split(" ").includes(name), name);
      }
      assert.ok(script.indexOf("apt-get install") < script.indexOf("useradd"), "packages before anything uses them");
      // Ubuntu's automatic updates may hold apt's lock at first boot: both apt lines wait for it and retry a mirror.
      const apt = script.split("\n").filter((line) => /apt-get (update|install)/.test(line));
      assert.equal(apt.length, 2);
      for (const line of apt) assert.match(line, / -o DPkg::Lock::Timeout=600 -o Acquire::Retries=3( |$)/);
      // The script and the files it installs are valid shell.
      const path = join(folder, "setup.sh");
      writeFileSync(path, script);
      execFileSync("bash", ["-n", path]);
      for (const name of ["prepare", "run"]) execFileSync("sh", ["-n", new URL(`../boat-template/${name}`, import.meta.url).pathname]);
      const order = boat.calls.map((c) => `${c.method} ${c.path.replace(/bx_\d+/, "ID")}`).filter((c) => !c.startsWith("GET"));
      assert.deepEqual(order, ["POST /sandboxes", "POST /sandboxes/ID/stop", "POST /saved-snapshots", "DELETE /sandboxes/ID"]);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("refuses a feed not signed with a trusted key, before calling boat", async () => {
    try {
      const { file } = feed(folder);
      const other = generateKeyPairSync("ed25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64");
      const run = await build(env(other), ["--feed", file]);
      assert.equal(run.code, 1);
      assert.match(run.err, /isn't signed with a pinned update key/);
      assert.equal(boat.calls.length, 0);
      // A scenario's own key is refused for anything but a loopback stand-in.
      const remote = await build({ ...env(other), BOAT_API_BASE: "https://boat.dev/api/v1" }, ["--feed", file]);
      assert.match(remote.err, /loopback stand-in only/);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("keeps the builder to look at when its setup fails, and saves nothing", async () => {
    try {
      const { file, key } = feed(folder);
      boat.setupResult = "failed";
      const run = await build(env(key), ["--feed", file]);
      assert.equal(run.code, 1);
      assert.match(run.err, /setup script failed/);
      assert.equal(boat.saved.size, 0);
      assert.equal(boat.machines.size, 1);
      assert.equal(run.err.includes(boat.key), false);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });
  it("takes a feed only this machine reaches, checks its pack here and hands it to the builder through boat's file API", async () => {
    // A pack over boat's 5 MiB file limit, from a feed served on loopback that names a tailnet-only address.
    const pack = Buffer.alloc(9 * 1024 * 1024 + 123);
    for (let i = 0; i < pack.length; i += 32) createHash("sha256").update(String(i)).digest().copy(pack, i);
    const url = "https://feed.example.ts.net:8443/box-1.2.3-x86_64-unknown-linux-musl.tar.gz";
    const { file, key } = feed(folder, undefined, pack, url);
    const served = createServer((req, res) => {
      const body = req.url === "/boxes.json" ? readFileSync(file) : req.url === "/box-1.2.3-x86_64-unknown-linux-musl.tar.gz" ? pack : null;
      res.writeHead(body ? 200 : 404).end(body ?? undefined);
    });
    await new Promise<void>((resolve) => served.listen(0, "127.0.0.1", resolve));
    try {
      const feedUrl = `http://127.0.0.1:${(served.address() as AddressInfo).port}/boxes.json`;
      boat.setupWaitsFor = "/tmp/kuvo-template-pack.complete";
      const run = await build(env(key), ["--feed", feedUrl, "--name", "kuvo-test"]);
      assert.equal(run.code, 0, run.err);
      assert.equal(boat.saved.get("kuvo-test")?.status, "ready");
      const create = boat.calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
      const script: string = create.body.setupScript;
      checkRentalAgents(script);
      assert.doesNotMatch(script, /\bcurl\b[^\n]*\$M\//, "the builder never downloads the uploaded release pack");
      assert.equal(script.includes("ts.net"), false);
      // The parts went in through boat's API, each under its limit, then the mark that they're all there.
      const puts = boat.calls.filter((c) => c.method === "PUT");
      assert.deepEqual(puts.map((c) => c.body.path), ["/tmp/kuvo-template-pack.000", "/tmp/kuvo-template-pack.001", "/tmp/kuvo-template-pack.002", "/tmp/kuvo-template-pack.complete"]);
      const builder = puts[0]!.path.split("/")[2]!;
      assert.ok(puts.every((c) => c.path === `/sandboxes/${builder}/files`));
      const order = boat.calls.map((c) => `${c.method} ${c.path.replace(/bx_\d+/, "ID")}`).filter((c) => !c.startsWith("GET"));
      assert.deepEqual(order, ["POST /sandboxes", "PUT /sandboxes/ID/files", "PUT /sandboxes/ID/files", "PUT /sandboxes/ID/files", "PUT /sandboxes/ID/files", "POST /sandboxes/ID/stop", "POST /saved-snapshots", "DELETE /sandboxes/ID"]);
      assert.equal(run.out.includes(boat.key) || run.err.includes(boat.key), false);
      // The builder's part of the script puts the parts it was sent back together, in order.
      const written = boat.written(builder);
      const box = join(folder, "builder");
      execFileSync("mkdir", ["-p", join(box, "media")]);
      for (const [path, bytes] of written) writeFileSync(join(box, path.replace("/tmp/", "")), bytes);
      const start = script.indexOf("waited=0");
      const end = script.indexOf("\n", script.indexOf("sudo rm -f /tmp/kuvo-template-pack.*"));
      const part = script.slice(start, end).replaceAll("sudo -u kuvo ", "").replaceAll("sudo ", "").replaceAll("/tmp/kuvo-template-pack", join(box, "kuvo-template-pack"));
      execFileSync("bash", ["-euc", `M=${JSON.stringify(join(box, "media"))}\n${part}`]);
      const assembled = readFileSync(join(box, "media", "box-1.2.3-x86_64-unknown-linux-musl.tar.gz"));
      assert.ok(assembled.equals(pack), "the builder gets the pack exactly");
      // …then checks it again against the signed SHA-256 and size before anything opens it.
      const sum = script.indexOf(`echo '${createHash("sha256").update(pack).digest("hex")}  '"$M/box-1.2.3-x86_64-unknown-linux-musl.tar.gz" | sha256sum -c -`);
      assert.ok(sum > end && sum < script.indexOf("tar -xzOf"));
      assert.match(script, new RegExp(`stat -c %s "\\$M/box-1\\.2\\.3-x86_64-unknown-linux-musl\\.tar\\.gz"\\)" = "${pack.length}"`));
      // --print-script reads the same feed and calls nothing on boat.
      boat.calls.length = 0;
      const printed = await build(env(key), ["--feed", feedUrl, "--print-script"]);
      assert.equal(printed.code, 0, printed.err);
      assert.equal(printed.out, script);
      assert.equal(boat.calls.length, 0);
    } finally { served.close(); rmSync(folder, { recursive: true, force: true }); }
  });

  it("refuses a pack beside the feed that isn't the signed one, before calling boat", async () => {
    try {
      const { file, key } = feed(folder, undefined, PACK, "https://feed.example.ts.net:8443/box-1.2.3-x86_64-unknown-linux-musl.tar.gz");
      writeFileSync(join(folder, "box-1.2.3-x86_64-unknown-linux-musl.tar.gz"), Buffer.from("not a real pacK"));
      const changed = await build(env(key), ["--feed", file, "--upload"]);
      assert.equal(changed.code, 1);
      assert.match(changed.err, /doesn't match the release's SHA-256/);
      writeFileSync(join(folder, "box-1.2.3-x86_64-unknown-linux-musl.tar.gz"), Buffer.concat([PACK, Buffer.from("!")]));
      const longer = await build(env(key), ["--feed", file, "--upload"]);
      assert.match(longer.err, /not the 15 the release names/);
      rmSync(join(folder, "box-1.2.3-x86_64-unknown-linux-musl.tar.gz"));
      const missing = await build(env(key), ["--feed", file, "--upload"]);
      assert.match(missing.err, /no box-1\.2\.3-x86_64-unknown-linux-musl\.tar\.gz beside the feed/);
      // A feed elsewhere on plain http isn't taken.
      const plain = await build(env(key), ["--feed", "http://feed.example.com/boxes.json"]);
      assert.match(plain.err, /a server on this machine/);
      assert.equal(boat.calls.length, 0);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });
});
