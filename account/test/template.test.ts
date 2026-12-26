// The template build (boat-template/build.mjs) against the boat stand-in, with a release feed
// signed by a key of the scenario's own (accepted only for a loopback stand-in).
import assert from "node:assert/strict";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, afterEach, before, beforeEach, describe, it } from "node:test";
import { checkRentalAgents } from "./rental-agents.ts";
import { FakeBoat } from "./fake-boat.ts";

const SCRIPT = new URL("../boat-template/build.mjs", import.meta.url).pathname;
const PACK = Buffer.from("not a real pack");
const PACK_URL = "https://github.com/serhatandic/kuvo/releases/download/v1.2.3/box-1.2.3-x86_64-unknown-linux-musl.tar.gz";

function feed(folder: string, signer = generateKeyPairSync("ed25519"), pack = PACK, url = PACK_URL, version = "1.2.3", kuvo: object = { kuvo: "box/1" }) {
  const sha256 = createHash("sha256").update(pack).digest("hex");
  // As scripts/sign-box.mjs signs a Rust release: each target's pack, and the compatibility pack.
  const manifest = Buffer.from(JSON.stringify({ ...kuvo, launch: "rust", version, spreads: true,
    pack: { url: url.replace(/-x86_64-unknown-linux-musl/, ""), sha256, size: pack.length },
    packs: { "x86_64-unknown-linux-musl": { url, sha256, size: pack.length } } }));
  const key = signer.publicKey.export({ format: "der", type: "spki" }).subarray(-32);
  const file = join(folder, "boxes.json");
  writeFileSync(file, JSON.stringify({ manifest: manifest.toString("base64"), signature: sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), signer.privateKey).toString("base64"), key: key.toString("base64url") }));
  return { file, key: key.toString("base64") };
}

type Run = Promise<{ code: number | null; out: string; err: string }>;
const build = (env: Record<string, string>, args: string[], started?: (child: ChildProcess) => void): Run => run(env, process.execPath, [SCRIPT, ...args], started);

function run(env: Record<string, string>, program: string, args: string[], started?: (child: ChildProcess) => void): Run {
  return new Promise((resolve) => {
    // Only what the script needs: nothing from the shell running the test.
    const child = spawn(program, args, { env: { PATH: process.env.PATH ?? "", ...env }, stdio: ["ignore", "pipe", "pipe"], cwd: new URL("../../", import.meta.url).pathname });
    let out = "", err = "";
    started?.(child);
    child.stdout.on("data", (c) => { out += c; });
    child.stderr.on("data", (c) => { err += c; });
    const timers = [setTimeout(() => child.kill("SIGTERM"), 60_000), setTimeout(() => child.kill("SIGKILL"), 75_000)];
    child.on("close", (code) => { timers.forEach(clearTimeout); resolve({ code, out, err }); });
  });
}

describe("template build", () => {
  const boat = new FakeBoat();
  let folder = "";
  before(() => boat.start());
  after(() => boat.stop());
  beforeEach(() => {
    folder = mkdtempSync(join(tmpdir(), "kuvo-template-test-"));
    boat.machines.clear(); boat.saved.clear(); boat.calls.length = 0; boat.setupResult = boat.checkResult = "done"; boat.failSaves.clear(); boat.failNext = null;
    boat.finishSaves(); boat.speak(); boat.asBuilt(); boat.buildState = boat.stopState = boat.loseAfterClear = ""; boat.keepSandboxes = false;
  });
  const env = (key: string) => ({ HOME: folder, BOAT_API_BASE: boat.base, BOAT_BUILD_KEY: boat.key, KUVO_TEST_TEMPLATE_KEY: key, KUVO_TEST_TEMPLATE_POLL_MS: "10" });

  it("checks the release, builds on a builder with no secrets, checks the image and only then saves it under its name", async () => {
    try {
      const { file, key } = feed(folder);
      const run = await build(env(key), ["--feed", file, "--name", "kuvo-test"]);
      assert.equal(run.code, 0, run.err);
      assert.match(run.out, /The image kuvo-test is ready with Kuvo 1\.2\.3/);
      assert.equal(boat.saved.get("kuvo-test")?.status, "ready");
      assert.equal(boat.machines.size, 0, "the builder and the check's sandbox are deleted");
      assert.deepEqual([...boat.saved.keys()], ["kuvo-test"], "and so is the image it was checked under");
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
      assert.deepEqual(order, ["DELETE /saved-snapshots/kuvo-test-next",
        "POST /sandboxes", "POST /sandboxes/ID/stop", "POST /saved-snapshots", "POST /sandboxes", "POST /saved-snapshots",
        "DELETE /sandboxes/ID", "DELETE /sandboxes/ID", "DELETE /saved-snapshots/kuvo-test-next"]);
      const [, check] = boat.calls.filter((c) => c.method === "POST" && c.path === "/sandboxes");
      assert.equal(check!.body.from, "kuvo-test-next");
      assert.equal(check!.body.noEnv, true);
      // It installs with the very command a rental's first start gives.
      const first = readFileSync(new URL("../boat-template/run", import.meta.url), "utf8").match(/install-linux [a-z]+ "/)![0];
      assert.ok(check!.body.setupScript.includes(`as_kuvo "$M/kuvo-install-bin" ${first}$M" .kuvo-code`));
      writeFileSync(path, check!.body.setupScript);
      execFileSync("bash", ["-n", path]);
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

  /** An image from an earlier release, in use. */
  const earlier = () => boat.saved.set("kuvo-rental", { name: "kuvo-rental", status: "ready", sourceSandboxId: "bx_earlier", starts: "bx_earlier" });
  /** Whatever went wrong: rentals still start from the earlier image, and nothing else is left at boat. */
  const asBefore = () => {
    assert.equal(boat.saved.get("kuvo-rental")?.starts, "bx_earlier");
    assert.deepEqual([...boat.saved.keys()], ["kuvo-rental"]);
    assert.equal(boat.machines.size, 0);
  };

  it("leaves the image in use as it was, and nothing at boat, when the setup, the check or a save fails", async () => {
    try {
      const { file, key } = feed(folder);
      const failures: [RegExp, () => void][] = [
        [/the setup script failed on bx_\d+ \(exit 1\)/, () => { boat.setupResult = "failed"; }],
        [/the check failed on bx_\d+ \(exit 1\)/, () => { boat.setupResult = "done"; boat.checkResult = "failed"; }],
        [/boat couldn't save kuvo-rental-next/, () => { boat.checkResult = "done"; boat.failSaves.add("kuvo-rental-next"); }],
        [/boat couldn't save kuvo-rental \(/, () => { boat.failSaves.add("kuvo-rental"); }],
        [/it couldn't be done in 0\.03 minutes/, () => { boat.setupResult = "running"; }],
      ];
      for (const [reason, fault] of failures) {
        earlier();
        fault();
        const run = await build(env(key), ["--feed", file, "--minutes", reason.source.includes("minutes") ? "0.03" : "5"]);
        assert.equal(run.code, 1);
        assert.match(run.err, reason);
        assert.equal(run.err.includes(boat.key), false);
        asBefore();
      }
      // --keep-builder leaves the builder to look at; the next build clears it.
      boat.setupResult = "failed";
      assert.equal((await build(env(key), ["--feed", file, "--keep-builder"])).code, 1);
      assert.equal(boat.machines.size, 1);
      boat.setupResult = "done";
      assert.equal((await build(env(key), ["--feed", file])).code, 0);
      assert.equal(boat.machines.size, 0);
      assert.notEqual(boat.saved.get("kuvo-rental")?.starts, "bx_earlier");
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  /** Ends once `ready`, looked at as boat is asked. Where that never comes it fails, so it can't keep the tests from ending. */
  const once = async (ready: () => boolean) => {
    for (const enough = Date.now() + 20_000; !ready();) {
      assert.ok(Date.now() < enough, `never came: ${ready}`);
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };

  it("clears up when it's stopped half-way, and what a build that was cut off left, but nothing without its label", async () => {
    try {
      const { file, key } = feed(folder);
      for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) {
        earlier();
        boat.checkResult = "running";
        const run = await build(env(key), ["--feed", file], (child) => {
          void once(() => boat.machines.size === 2).then(() => child.kill(signal));
        });
        assert.equal(run.code, 1, signal);
        assert.match(run.err, /it was stopped/);
        asBefore();
      }
      // Killed outright, it leaves all it made. (A rental and another name's build are nobody's to clear.)
      boat.machines.set("bx_rental", { id: "bx_rental", state: "ready", labels: { "kuvo-rental": "sbx_a" } });
      boat.machines.set("bx_other", { id: "bx_other", state: "ready", labels: { "kuvo-template-build": "kuvo-other" } });
      // Nor are rentals that took the builder's label, or its name too, along with its disk.
      boat.machines.set("bx_rental2", { id: "bx_rental2", state: "ready", name: "sbx_b", labels: { "kuvo-rental": "sbx_b", "kuvo-template-build": "kuvo-rental" } });
      boat.machines.set("bx_rental3", { id: "bx_rental3", state: "ready", name: "kuvo-rental-build-x", labels: { "kuvo-rental": "sbx_c", "kuvo-template-build": "kuvo-rental" } });
      boat.machines.set("bx_rental4", { id: "bx_rental4", state: "ready", name: "sbx_d", labels: { "kuvo-template-build": "kuvo-rental" } });
      await build(env(key), ["--feed", file], (child) => { void once(() => boat.machines.size === 7).then(() => child.kill("SIGKILL")); });
      assert.equal(boat.machines.size, 7);
      assert.ok(boat.saved.has("kuvo-rental-next"));
      boat.checkResult = "done";
      const run = await build(env(key), ["--feed", file]);
      assert.equal(run.code, 0, run.err);
      assert.deepEqual([...boat.machines.keys()], ["bx_rental", "bx_other", "bx_rental2", "bx_rental3", "bx_rental4"]);
      assert.deepEqual([...boat.saved.keys()], ["kuvo-rental"]);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  /** Runs `then` once the build says `text`. */
  const said = (text: string, then: (child: ChildProcess) => void) => (child: ChildProcess) => {
    let out = "", done = false;
    child.stdout!.on("data", (c) => { out += c; if (!done && out.includes(text)) { done = true; then(child); } });
  };

  it("never deletes the builder while boat may still be saving the image from it", async () => {
    try {
      const { file, key } = feed(folder);
      const asked = (then: (child: ChildProcess) => void) => (child: ChildProcess) =>
        void once(() => boat.calls.some((c) => c.method === "POST" && c.body?.name === "kuvo-rental" && c.path === "/saved-snapshots")).then(() => then(child));
      const waits = "Waiting for boat to finish saving kuvo-rental";
      // Stopped, out of time, or without an answer: boat finishes the save, and that's the image.
      const cuts: [string, string, () => void, (child: ChildProcess) => void][] = [
        ["stopped", "5", () => { boat.holdSave = "kuvo-rental"; }, (child) => { asked((c) => c.kill("SIGINT"))(child); said(waits, () => boat.finishSaves())(child); }],
        ["out of time", "0.05", () => { boat.holdSave = "kuvo-rental"; }, said(waits, () => boat.finishSaves())],
        ["no answer", "5", () => { boat.silentAfterSave = "kuvo-rental"; }, said(waits, () => boat.speak())],
      ];
      for (const [what, minutes, fault, during] of cuts) {
        earlier();
        fault();
        const run = await build(env(key), ["--feed", file, "--minutes", minutes], during);
        assert.equal(boat.saved.get("kuvo-rental")?.status, "ready", `${what}: ${run.err}`);
        assert.notEqual(boat.saved.get("kuvo-rental").starts, "bx_earlier", what);
        assert.equal(run.code, 0, `${what}: ${run.err}`);
        assert.match(run.out, /The image kuvo-rental is ready/, what);
        assert.equal(boat.machines.size, 0, what);
        assert.deepEqual([...boat.saved.keys()], ["kuvo-rental"], what);
        boat.calls.length = 0;
      }
      // Boat never says: the builder stays, and so it does for --clear until the save has ended.
      earlier();
      boat.holdSave = "kuvo-rental";
      const run = await build(env(key), ["--feed", file], asked((child) => child.kill("SIGTERM")));
      assert.equal(run.code, 2 + 4, run.err);
      assert.match(run.err, /Left at boat, for the next build to clear: bx_\d+: boat may still be saving it as kuvo-rental/);
      assert.equal(boat.machines.size, 1);
      assert.equal((await build(env(key), ["--clear"])).code, 4);
      assert.equal(boat.machines.size, 1);
      boat.finishSaves();
      await build(env(key), ["--clear"]);
      assert.equal((await build(env(key), ["--clear"])).code, 0);
      assert.equal(boat.machines.size, 0);
      assert.equal(boat.saved.get("kuvo-rental")?.status, "ready");
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("waits for the image's rules, which boat starts late, and says which step of the check failed", async () => {
    try {
      const { file, key } = feed(folder);
      const starting = (seconds: number) => Array.from({ length: seconds }, () => "activating");
      boat.image.firewall = [...starting(60), "active"];
      const slow = await build(env(key), ["--feed", file]);
      assert.equal(slow.code, 0, slow.err);
      const faults: [RegExp, Partial<typeof boat.image>][] = [
        [/service: .* \(exit code 21\)/, { enabled: false }],
        [/firewall: .* \(exit code 22\)/, { firewall: ["inactive", "activating", "failed", "active"] }],
        [/firewall: .* \(exit code 22\)/, { firewall: [...starting(61), "active"] }],
        [/clean: .* \(exit code 23\)/, { clean: false }],
        [/install: .* \(exit code 24\)/, { installs: false }],
        [/version: .* \(exit code 25\)/, { version: "1.2.2" }],
        [/selftest: .* \(exit code 26\)/, { selftest: false }],
      ];
      for (const [reason, fault] of faults) {
        earlier();
        boat.asBuilt();
        Object.assign(boat.image, fault);
        const run = await build(env(key), ["--feed", file]);
        assert.equal(run.code, 1);
        assert.match(run.err, new RegExp(`the check failed on bx_\\d+ at ${reason.source}`));
        asBefore();
      }
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("says the image is ready only if it still is after clearing up", async () => {
    try {
      const { file, key } = feed(folder);
      boat.loseAfterClear = "kuvo-rental";
      const run = await build(env(key), ["--feed", file]);
      assert.equal(run.code, 2, run.err);
      assert.doesNotMatch(run.out, /is ready/);
      assert.match(run.err, /boat had saved kuvo-rental, but it's no longer this build's image/);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("stops at once when a sandbox ends in error or is cancelled", async () => {
    try {
      const { file, key } = feed(folder);
      const ends: [RegExp, () => void][] = [
        [/the setup script can't go on: boat says bx_\d+ is in error/, () => { boat.buildState = "error"; }],
        [/the setup script can't go on: boat says bx_\d+ is cancelled/, () => { boat.buildState = "cancelled"; }],
        [/saving it can't go on: boat says bx_\d+ is in error/, () => { boat.buildState = ""; boat.stopState = "error"; }],
        [/saving it can't go on: boat says bx_\d+ is cancelled/, () => { boat.stopState = "cancelled"; }],
      ];
      for (const [reason, fault] of ends) {
        earlier();
        fault();
        const run = await build(env(key), ["--feed", file, "--minutes", "0.2"]);
        assert.equal(run.code, 1);
        assert.match(run.err, reason);
        asBefore();
      }
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("counts reading the release and clearing up in its minutes", async () => {
    const silent = createServer(() => {});
    try {
      const { file, key } = feed(folder);
      await new Promise<void>((resolve) => silent.listen(0, "127.0.0.1", resolve));
      const began = Date.now();
      const unread = await build(env(key), ["--feed", `http://127.0.0.1:${(silent.address() as AddressInfo).port}/boxes.json`, "--minutes", "0.03"]);
      assert.equal(unread.code, 1, "it ends by itself");
      assert.match(unread.err, /the release feed couldn't be read/);
      assert.ok(Date.now() - began < 30_000);
      // Boat keeps what it's asked to delete, so clearing up takes all the time it's given.
      boat.setupResult = "running";
      boat.keepSandboxes = true;
      let first = 0, last = 0;
      const run = await build(env(key), ["--feed", file, "--minutes", "0.03"], (child) => {
        const look = setInterval(() => { if (boat.calls.length) { first ||= Date.now(); if (boat.calls.length > seen) { seen = boat.calls.length; last = Date.now(); } } }, 5);
        let seen = 0;
        child.on("close", () => clearInterval(look));
      });
      assert.equal(run.code, 1 + 4, run.err);
      assert.ok(last - first < 2100, `boat was asked for ${last - first} ms of 1800`);
    } finally { silent.closeAllConnections(); silent.close(); rmSync(folder, { recursive: true, force: true }); }
  });

  it("clears a sandbox that shows up after its create had no answer", async () => {
    try {
      const { file, key } = feed(folder);
      earlier();
      boat.loseCreate = true;
      const run = await build(env(key), ["--feed", file]);
      assert.equal(run.code, 1);
      assert.match(run.err, /boat couldn't be reached/);
      assert.ok(boat.calls.some((c) => c.method === "DELETE" && c.path.startsWith("/sandboxes/")));
      asBefore();
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("makes nothing when boat is away or refuses the key", async () => {
    try {
      const { file, key } = feed(folder);
      const away = await build({ ...env(key), BOAT_API_BASE: "http://127.0.0.1:1" }, ["--feed", file]);
      assert.equal(away.code, 1);
      assert.match(away.err, /boat couldn't be reached/);
      const refused = await build({ ...env(key), BOAT_BUILD_KEY: "boat_another_key_1234" }, ["--feed", file]);
      assert.match(refused.err, /answered 401 unauthorized/);
      assert.equal(refused.err.includes("boat_another_key_1234"), false);
      assert.equal(boat.machines.size + boat.saved.size, 0);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("reads a release after 0.8.0 too, and only the one it was asked for", async () => {
    try {
      const { file, key } = feed(folder, undefined, PACK, PACK_URL, "0.8.1", { kuvo: "box/2", requires: "0.8.0" });
      const run = await build(env(key), ["--release", "0.8.1", "--feed", file]);
      assert.equal(run.code, 0, run.err);
      assert.match((await build(env(key), ["--release", "0.8.2", "--feed", file])).err, /is 0\.8\.1's, not 0\.8\.2's/);
      assert.match((await build(env(key), [])).err, /name the release/);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  it("takes only a release the builder can download itself, before calling boat", async () => {
    try {
      const { file, key } = feed(folder, undefined, PACK, "http://127.0.0.1:8790/box-1.2.3-x86_64-unknown-linux-musl.tar.gz");
      assert.match((await build(env(key), ["--feed", file])).err, /pack's address isn't a plain https one/);
      const quoted = feed(folder, undefined, PACK, "https://feed.example.test/it's/box-1.2.3-x86_64-unknown-linux-musl.tar.gz");
      assert.match((await build(env(quoted.key), ["--feed", quoted.file])).err, /pack's address isn't a plain https one/);
      for (const address of ["http://127.0.0.1:1/boxes.json", "http://feed.example.com/boxes.json"]) {
        assert.match((await build(env(key), ["--feed", address])).err, /an https address or a file|couldn't be read/);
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
      assert.equal(printed.out, boat.calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!.body.setupScript);
    } finally { rmSync(folder, { recursive: true, force: true }); }
  });

  // scripts/release-image.sh, the release's last step. (release.sh runs on the Mac that ships.)
  describe("at a release", { skip: process.platform !== "darwin" }, () => {
    const VERSION = "0.8.0-beta.200";
    const root = new URL("../../", import.meta.url).pathname;
    let site: ReturnType<typeof createServer>;
    let served = "", keys = "";
    beforeEach(async () => {
      keys = join(folder, "keys");
      mkdirSync(join(folder, "bin"));
      mkdirSync(keys);
      const signed = feed(folder, undefined, PACK, PACK_URL, VERSION);
      served = "";
      site = createServer((req, res) => { served = req.url!; res.end(readFileSync(signed.file)); });
      await new Promise<void>((resolve) => site.listen(0, "127.0.0.1", resolve));
      writeFileSync(join(keys, "test-keys"), "");
      writeFileSync(join(keys, "keys.json"), JSON.stringify({ release: signed.key }));
      writeFileSync(join(keys, "boat-key"), `${boat.key}\n`);
      writeFileSync(join(keys, "address"), `http://127.0.0.1:${(site.address() as AddressInfo).port}`);
      keychain('echo asked >> "$HOME/keychain"; exit 44');
      earlier();
    });
    afterEach(async () => { await new Promise((resolve) => site.close(resolve)); rmSync(folder, { recursive: true, force: true }); });
    /** What the login Keychain does when it's asked for the image's key. */
    const keychain = (does: string) => {
      writeFileSync(join(folder, "bin/security"), `#!/bin/sh\n[ "$*" = 'find-generic-password -s Kuvo rental image key -a boat -w' ] || exit 2\n${does}\n`);
      chmodSync(join(folder, "bin/security"), 0o700);
    };
    const shell = () => ({ HOME: folder, BUILD_HOME: join(folder, "home"), PATH: `${join(folder, "bin")}:${process.env.PATH}`, BOAT_API_BASE: boat.base, KUVO_TEST_TEMPLATE_POLL_MS: "10", KUVO_TEST_KEYCHAIN_SECONDS: "2" });
    const image = (version = VERSION, ...more: string[]) => run(shell(), "bash", [join(root, "scripts/release.sh"), "image", version, "--test", keys, ...more]);
    /** The release's own end, with the parts of release.sh it uses. */
    const release = (version = VERSION, started?: (child: ChildProcess) => void, test = keys) => run({ ...shell(), KEYS: keys, TESTS: test, VERSION: version }, "bash", ["-c", `set -euo pipefail
      say() { printf '%s\\n' "$*"; }; phase() { say "→ $1"; }
      json() { node -e 'process.stdout.write(JSON.parse(require("fs").readFileSync(process.argv[1]))[process.argv[2]])' "$@"; }
      lanes() { node scripts/release-lanes.mjs "$@"; }
      TEST=$TESTS ADDRESS=$(cat "$KEYS/address") LANE=$(lanes lane "$VERSION") R=$BUILD_HOME/release PUBLISH_LOCK=$HOME/publish.lock BUILD_LOCK="" SHIP_LOCK="" SHIPPING=1
      touch "$PUBLISH_LOCK"
      trap 'exit 130' INT TERM HUP
      source scripts/release-image.sh
      say "$VERSION is published"
      image_after_release`], started);
    const last = (text: string) => text.trim().split("\n").at(-1)!;

    it("makes the image from the release's own record, and says so last", async () => {
      const done = await release();
      assert.equal(done.code, 0, done.err);
      assert.match(done.out, /^0\.8\.0-beta\.200 is published\n/);
      assert.equal(last(done.out), `The rental image is ready: new rentals start with Kuvo ${VERSION}.`);
      assert.equal(served, `/download/v${VERSION}/boxes.json`);
      assert.notEqual(boat.saved.get("kuvo-rental")?.starts, "bx_earlier");
      assert.equal(existsSync(join(folder, "publish.lock")), false, "another release may start meanwhile");
      assert.ok(existsSync(join(folder, "home/release/done/image")));
      assert.equal((done.out + done.err).includes(boat.key), false);
      // By itself, the same.
      const again = await image();
      assert.equal(again.code, 0, again.err);
      assert.match(last(again.out), /^The rental image is ready/);
    });

    it("ends well whatever goes wrong, with one last line that says what to do", async () => {
      const faults: [string, RegExp, () => void][] = [
        ["build", /^No new rental image \(above\)\. Rentals start from the last good one\. To try again, run scripts\/release\.sh image/, () => { boat.setupResult = "failed"; }],
        ["check", /^No new rental image \(above\)/, () => { boat.setupResult = "done"; boat.checkResult = "failed"; }],
        ["boat", /^No new rental image \(above\)/, () => { boat.checkResult = "done"; boat.failNext = { prefix: "/sandboxes", status: 503, code: "unavailable" }; }],
        ["key", /^No new rental image: the test folder has no boat-key/, () => rmSync(join(keys, "boat-key"))],
      ];
      for (const [what, line, fault] of faults) {
        fault();
        const done = await release();
        assert.equal(done.code, 0, what);
        assert.match(last(done.out), line, what);
        assert.equal((done.out + done.err).includes(boat.key), false);
        asBefore();
      }
      assert.equal((await image()).code, 1, "by itself, it says it made none");
      assert.equal(existsSync(join(folder, "keychain")), false, "a test release never opens the Keychain");
      // (A real release, up to its key: the Keychain here never has one, so nothing goes to boat.)
      const real = await release(VERSION, undefined, "");
      assert.equal(real.code, 0, real.err);
      assert.match(last(real.out), /^No new rental image: the login Keychain has no "Kuvo rental image key"\. Add it \(account\/README\.md/);
      assert.ok(existsSync(join(folder, "keychain")));
    });

    it("ends well when the Keychain waits for a password, and when what it prints to is gone", async () => {
      keychain("exec sleep 60");
      const locked = await release(VERSION, undefined, "");
      assert.equal(locked.code, 0, locked.err);
      assert.match(last(locked.out), /^No new rental image: the login Keychain didn't give "Kuvo rental image key"\. Unlock it/);
      const unread = await release(VERSION, (child) => { child.stdout!.once("data", () => child.stdout!.destroy()); });
      assert.equal(unread.code, 0, unread.err);
      assert.notEqual(boat.saved.get("kuvo-rental")?.starts, "bx_earlier", unread.err);
    });

    it("stopped half-way, clears up and leaves the release as it ended", async () => {
      boat.checkResult = "running";
      const done = await release(VERSION, (child) => { void once(() => boat.machines.size === 2).then(() => child.kill("SIGTERM")); });
      assert.equal(done.code, 0, done.err);
      assert.match(done.err, /it was stopped/);
      assert.match(last(done.out), /^No new rental image \(above\)/);
      asBefore();
    });

    it("says in its last line what's left at boat, and the command that clears it", async () => {
      boat.checkResult = "failed";
      boat.keepSandboxes = true;
      const done = await release();
      assert.equal(done.code, 0, done.err);
      assert.match(last(done.out), /^No new rental image \(above\)\. .* Something it made is still at Boat; in an hour, clear it with scripts\/release\.sh image 0\.8\.0-beta\.200 --test \S+ --clear$/);
      const stuck = await image(VERSION, "--clear");
      assert.equal(stuck.code, 1);
      assert.match(last(stuck.out), /^Not all is cleared at Boat/);
      boat.keepSandboxes = false;
      // Also with a beta that gets no image, and without reading a release.
      served = "";
      const clear = await image("0.8.1-beta.1", "--clear");
      assert.equal(clear.code, 0, clear.err);
      assert.equal(last(clear.out), "Nothing an image build made is left at Boat.");
      assert.equal(served, "");
      asBefore();
    });

    it("doesn't say the last good image is in use when boat may still finish the new one", async () => {
      boat.holdSave = "kuvo-rental";
      const done = await release(VERSION, said("Saving it as kuvo-rental…", (child) => {
        void once(() => boat.saved.get("kuvo-rental")?.status === "saving").then(() => child.kill("SIGTERM"));
      }));
      assert.equal(done.code, 0, done.err);
      assert.match(last(done.out), /^It isn't certain which image new rentals start from \(above\)/);
      assert.match(last(done.out), /--clear$/);
      assert.doesNotMatch(done.out, /last good one/);
      assert.equal(existsSync(join(folder, "home/release/done/image")), false);
    });

    it("from 0.8.0 on makes none for a beta", async () => {
      const done = await release("0.8.1-beta.1");
      assert.equal(done.code, 0, done.err);
      assert.equal(last(done.out), "0.8.1-beta.1 is published");
      assert.equal(boat.calls.length, 0);
    });
  });
});
