// The template build (boat-template/build.mjs) against the boat stand-in, with a release feed
// signed by a key of the scenario's own (accepted only for a loopback stand-in).
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
    boat.machines.clear(); boat.saved.clear(); boat.calls.length = 0; boat.setupResult = "done";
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
      // The pack: downloaded, then its SHA-256 and size checked before anything opens it.
      const name = PACK_URL.split("/").at(-1);
      const at = (text: string) => { const i = script.indexOf(text); assert.notEqual(i, -1, text); return i; };
      const downloaded = at(`curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$M/${name}" '${PACK_URL}'`);
      const digest = at(`echo '${createHash("sha256").update(PACK).digest("hex")}  '"$M/${name}" | sha256sum -c -`);
      const size = at(`[ "$(stat -c %s "$M/${name}")" = "${PACK.length}" ]`);
      const opened = at(`tar -xzOf "$M/${name}"`);
      assert.ok(downloaded < digest && digest < opened && downloaded < size && size < opened);
      assert.match(script, /^set -euo pipefail$/m, "a failed check stops the script");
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

  it("takes only a release the builder can download itself, before calling boat", async () => {
    try {
      const { file, key } = feed(folder, undefined, PACK, "http://127.0.0.1:8790/box-1.2.3-x86_64-unknown-linux-musl.tar.gz");
      assert.match((await build(env(key), ["--feed", file])).err, /pack's address isn't a plain https one/);
      const quoted = feed(folder, undefined, PACK, "https://feed.example.test/it's/box-1.2.3-x86_64-unknown-linux-musl.tar.gz");
      assert.match((await build(env(quoted.key), ["--feed", quoted.file])).err, /pack's address isn't a plain https one/);
      for (const address of ["http://127.0.0.1:8790/boxes.json", "http://feed.example.com/boxes.json"]) {
        assert.match((await build(env(key), ["--feed", address])).err, /an https address or a file/);
      }
      assert.equal(boat.calls.length, 0);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("--print-script prints the script a build would send and calls nothing on boat", async () => {
    try {
      const { file, key } = feed(folder);
      const printed = await build(env(key), ["--feed", file, "--print-script"]);
      assert.equal(printed.code, 0, printed.err);
      assert.equal(boat.calls.length, 0);
      await build(env(key), ["--feed", file]);
      assert.equal(printed.out, boat.calls.find((c) => c.path === "/sandboxes")!.body.setupScript);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });
});
