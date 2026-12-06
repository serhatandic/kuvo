import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));
const targets = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm"];
const sum = file => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
test("native packs sign together with a separately signed stored bridge", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-pack-test-"));
  const previousUmask = process.umask(0o077);
  t.after(() => { process.umask(previousUmask); fs.rmSync(root, { recursive: true, force: true }); });
  const env = { PATH: process.env.PATH, HOME: root, TMPDIR: root, NODE: process.execPath };
  const run = (command, args, extra = {}) => execFileSync(command, args, { cwd: repo, env: { ...env, ...extra }, encoding: "utf8" });
  const version = "9.0.0-beta.1";
  const release = path.join(root, "release");
  fs.mkdirSync(release);
  for (const target of targets) {
    const program = path.join(root, target);
    fs.mkdirSync(program);
    const executable = path.join(program, target.includes("windows") ? "kuvo-box.exe" : "kuvo-box");
    fs.writeFileSync(executable, target);
    if (target.includes("windows")) {
      assert.throws(() => run("sh", ["scripts/box-release.sh", "--rust-pack", target, executable, version, path.join(root, "missing-runtime")]), /libunwind.dll/);
      fs.writeFileSync(path.join(program, "libunwind.dll"), "libunwind.dll");
      assert.throws(() => run("sh", ["scripts/box-release.sh", "--rust-pack", target, executable, version, path.join(root, "missing-starter")]), /kuvo-starter.exe/);
      fs.writeFileSync(path.join(program, "kuvo-starter.exe"), "kuvo-starter.exe");
      assert.ok(!fs.existsSync(path.join(root, "missing-starter")));
    }
    const out = path.join(root, `pack-${target}`);
    run("sh", ["scripts/box-release.sh", "--rust-pack", target, executable, version, out]);
    const archive = path.join(out, `box-${version}-${target}.tar.gz`);
    const extracted = path.join(out, "extracted");
    fs.mkdirSync(extracted);
    run("tar", ["-xpzf", archive, "-C", extracted]);
    assert.equal(fs.statSync(root).mode & 0o777, 0o700);
    for (const dir of [".", "bin", "bin/runtime", "config/opencode/plugins"]) assert.equal(fs.statSync(path.join(extracted, dir)).mode & 0o777, 0o755, dir);
    const manifest = JSON.parse(fs.readFileSync(path.join(extracted, "box.json")));
    assert.equal(manifest.launch, "rust");
    assert.equal(manifest.version, version);
    assert.ok(!Object.keys(manifest.files).some(name => name.startsWith("engine/")), "no private OpenCode program in native packs");
    assert.deepEqual(fs.readFileSync(path.join(out, "box.json")), fs.readFileSync(path.join(extracted, "box.json")));
    for (const [name, hash] of Object.entries(manifest.files)) {
      assert.equal(sum(path.join(extracted, name)), hash, name);
    }
    const programName = path.basename(executable);
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin", programName)), fs.readFileSync(executable));
    const resource = name => fs.readFileSync(path.join(repo, "box/resources", name));
    for (const name of ["kuvo-link.js", ".kuvo-start-keeper", "kuvo-start", "kuvo-npx", "runtime/node"]) {
      const file = path.join(extracted, "bin", name);
      const mode = fs.statSync(file).mode & 0o777;
      assert.equal(mode, name === "kuvo-link.js" ? 0o600 : ["kuvo-npx", "runtime/node"].includes(name) ? 0o755 : 0o700);
    }
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin/kuvo-link.js")), resource("keeper/legacy-link.js"));
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin/.kuvo-start-keeper")), fs.readFileSync(path.join(extracted, "bin/kuvo-start")));
    assert.ok(!fs.existsSync(path.join(extracted, "bin/kuvo-agents.js")));
    for (const wrapper of ["kuvo-npx", "runtime/node"]) {
      const body = fs.readFileSync(path.join(extracted, "bin", wrapper), "utf8");
      assert.match(body, /\/bin\/kuvo-box" bun/);
      assert.ok(!body.includes("/engine/"));
    }
    for (const name of ["integrations.json", "integrations-mac.json", "mcp-catalog.json"])
      assert.deepEqual(fs.readFileSync(path.join(extracted, "bin", name)), resource("catalogs/" + name));
    if (target.includes("windows")) {
      for (const name of ["kuvo-starter.exe", "libunwind.dll"])
        assert.equal(fs.readFileSync(path.join(extracted, "bin", name), "utf8"), name);
    } else {
      assert.deepEqual(fs.readFileSync(path.join(out, "kuvo-install-bin")), fs.readFileSync(executable));
      assert.deepEqual(fs.readFileSync(path.join(out, "kuvo-install")), resource("install/kuvo-install"));
      assert.doesNotMatch(fs.readFileSync(path.join(out, "kuvo-install"), "utf8"), /engine\.tgz|BUN_BE_BUN/, "native media must never download or run the private OpenCode");
    }
    fs.copyFileSync(archive, path.join(release, `box-${version}-${target}.tar.gz`));
  }
  const primary = path.join(release, `box-${version}.tar.gz`);
  fs.copyFileSync(path.join(release, `box-${version}-aarch64-apple-darwin.tar.gz`), primary);
  const { privateKey } = crypto.generateKeyPairSync("ed25519");
  const key = privateKey.export({ type: "pkcs8", format: "pem" });
  const pin = JSON.parse(fs.readFileSync(path.join(repo, "box/resources/shared/engine-pin.json")));
  const bridgePack = path.join(release, "box-9.0.0-beta.0.tar.gz");
  fs.writeFileSync(bridgePack, "a stored test bridge");
  const bridgeManifest = Buffer.from(JSON.stringify({ kuvo: "box/1", version: "9.0.0-beta.0", spreads: true, engine: pin.version,
    pack: { url: "https://test.invalid/box-9.0.0-beta.0.tar.gz", sha256: sum(bridgePack), size: fs.statSync(bridgePack).size } }));
  const bridge = JSON.stringify({ manifest: bridgeManifest.toString("base64"), signature: crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bridgeManifest]), privateKey).toString("base64"),
    key: crypto.createPublicKey(privateKey).export({ type: "spki", format: "der" }).subarray(-32).toString("base64url") });
  const bridgeFile = path.join(release, "bridge.json");
  fs.writeFileSync(bridgeFile, bridge);
  const sign = () => run(process.execPath, ["scripts/sign-box.mjs", version, primary, `https://test.invalid/box-${version}.tar.gz`, "--rust-packs", "--bridge", bridgeFile],
    { KUVO_BOX_SIGNING_KEY: key, KUVO_BOX_SPREADS: "1" });
  const record = JSON.parse(sign());
  const signedBytes = Buffer.from(record.manifest, "base64");
  assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), signedBytes]),
    crypto.createPublicKey(privateKey), Buffer.from(record.signature, "base64")));
  const manifest = JSON.parse(signedBytes);
  assert.equal(manifest.launch, "rust");
  assert.equal(manifest.bridge, bridge);
  assert.equal(manifest.pack.sha256, manifest.packs["aarch64-apple-darwin"].sha256);
  for (const target of targets) assert.equal(manifest.packs[target].sha256, sum(path.join(release, `box-${version}-${target}.tar.gz`)));
  // Drift one target's compatibility engine facts inside an otherwise valid archive.
  const windowsPack = path.join(release, `box-${version}-x86_64-pc-windows-gnullvm.tar.gz`);
  const before = fs.readFileSync(windowsPack);
  const drift = path.join(root, "drift");
  fs.mkdirSync(drift);
  run("tar", ["-xzf", windowsPack, "-C", drift]);
  const box = JSON.parse(fs.readFileSync(path.join(drift, "box.json")));
  box.windows.x86_64.url = "https://test.invalid/different-engine.tgz";
  fs.writeFileSync(path.join(drift, "box.json"), JSON.stringify(box));
  run("tar", ["-czf", windowsPack, "-C", drift, "."]);
  assert.throws(sign, /doesn't contain the expected Rust release and engine builds/);
  fs.writeFileSync(windowsPack, before);
  fs.renameSync(windowsPack, windowsPack + ".missing");
  assert.throws(sign);
  fs.renameSync(windowsPack + ".missing", windowsPack);
  // A stored bridge pack can never be silently replaced with bytes of our own.
  fs.appendFileSync(bridgePack, "tampered");
  assert.throws(sign, /stored bridge pack doesn't match/);
  fs.writeFileSync(bridgePack, "a stored test bridge");
  fs.copyFileSync(path.join(release, `box-${version}-x86_64-apple-darwin.tar.gz`), primary);
  assert.throws(sign, /primary pack must be the Apple silicon/);
});

test("native catalogs and route fixture catalogs describe the same releases", () => {
  const read = file => JSON.parse(fs.readFileSync(path.join(repo, file)));
  for (const name of ["integrations.json", "mcp-catalog.json"])
    assert.deepEqual(read("box/resources/catalogs/" + name), read("box/test/fixtures/routes/box/" + name));
  const machine = read("box/resources/catalogs/integrations.json").integrations;
  const mac = read("box/resources/catalogs/integrations-mac.json").integrations;
  assert.deepEqual(mac.filter(each => !each.macOnly), machine);
  assert.deepEqual(mac.filter(each => each.macOnly).map(each => each.id), ["apple-calendar"]);
  for (const entry of mac) for (const variable of Object.values(entry.variables ?? {})) {
    assert.match(variable, /^KUVO_KEY_[A-Z0-9_]+$/);
    assert.ok(JSON.stringify(entry.settings).includes(`{file:~/.kuvo-code/box/keys/${variable}}`));
  }
});
