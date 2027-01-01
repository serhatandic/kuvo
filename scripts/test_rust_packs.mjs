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
test("0.8.1 uses six named packs and carries the unchanged signed bridge from 0.8.0", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-pack-test-"));
  const previousUmask = process.umask(0o077);
  t.after(() => { process.umask(previousUmask); fs.rmSync(root, { recursive: true, force: true }); });
  const env = { PATH: process.env.PATH, HOME: root, TMPDIR: root, NODE: process.execPath };
  const run = (command, args, extra = {}) => execFileSync(command, args, { cwd: repo, env: { ...env, ...extra }, encoding: "utf8", stdio: "pipe" });
  const version = "0.8.1";
  const stage = path.join(root, "test-releases", version);
  const carried = path.join(stage, "signed/carried");
  const release = path.join(root, "media");
  for (const dir of [carried, path.join(stage, "signed/box-work"), path.join(stage, "gateway")]) fs.mkdirSync(dir, { recursive: true });
  for (const target of targets) {
    const program = path.join(root, target);
    fs.mkdirSync(program);
    const executable = path.join(program, target.includes("windows") ? "kuvo-box.exe" : "kuvo-box");
    fs.writeFileSync(executable, '#!/bin/sh\n[ "$1" = selftest ]\n# ' + target + "\n");
    if (target.includes("windows")) {
      assert.throws(() => run("sh", ["scripts/box-release.sh", "--rust-pack", target, executable, version, path.join(root, "missing-runtime")]), /libunwind.dll/);
      fs.writeFileSync(path.join(program, "libunwind.dll"), "libunwind.dll");
      assert.throws(() => run("sh", ["scripts/box-release.sh", "--rust-pack", target, executable, version, path.join(root, "missing-starter")]), /kuvo-starter.exe/);
      fs.writeFileSync(path.join(program, "kuvo-starter.exe"), "kuvo-starter.exe");
      assert.ok(!fs.existsSync(path.join(root, "missing-starter")));
    }
    const out = path.join(stage, "packs", target);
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
    for (const name of ["kuvo-link.js", ".kuvo-start-keeper", "kuvo-start", "kuvo-switch-from-beta", "kuvo-npx", "runtime/node"]) {
      const file = path.join(extracted, "bin", name);
      const mode = fs.statSync(file).mode & 0o777;
      assert.equal(mode, name === "kuvo-link.js" ? 0o600 : ["kuvo-npx", "runtime/node"].includes(name) ? 0o755 : 0o700);
    }
    assert.equal(manifest.files["bin/kuvo-switch-from-beta"], sum(path.join(extracted, "bin/kuvo-switch-from-beta")));
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin/kuvo-switch-from-beta")), resource("keeper/kuvo-switch-from-beta"));
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin/kuvo-link.js")), resource("keeper/legacy-link.js"));
    assert.deepEqual(fs.readFileSync(path.join(extracted, "bin/.kuvo-start-keeper")), fs.readFileSync(path.join(extracted, "bin/kuvo-start")));
    assert.ok(!fs.existsSync(path.join(extracted, "bin/kuvo-agents.js")));
    for (const wrapper of ["kuvo-npx", "runtime/node"]) {
      const body = fs.readFileSync(path.join(extracted, "bin", wrapper), "utf8");
      assert.match(body, /\/bin\/kuvo-box" bun/);
      assert.ok(!body.includes("/engine/"));
    }
    assert.match(fs.readFileSync(path.join(extracted, "bin/kuvo-wake"), "utf8"), /\/bin\/kuvo-box" wake "\$@"\n$/);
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
  }
  const primary = path.join(release, `box-${version}-aarch64-apple-darwin.tar.gz`);
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  const key = privateKey.export({ type: "pkcs8", format: "pem" });
  const pin = JSON.parse(fs.readFileSync(path.join(repo, "box/resources/shared/engine-pin.json")));
  const envelope = body => {
    const bytes = Buffer.from(JSON.stringify(body));
    const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), privateKey);
    return JSON.stringify({ manifest: bytes.toString("base64"), signature: signature.toString("base64"), key: publicKey.export({ format: "jwk" }).x });
  };
  const at = "https://test.invalid/download/v0.8.1";
  const oldPack = name => ({ url: `https://test.invalid/download/v0.8.0/${name}`, sha256: "a".repeat(64), size: 1 });
  const old = { kuvo: "box/1", spreads: true, engine: pin.version, switchAt: "2026-01-01T00:00:00Z" };
  const frozen = path.join(root, "already-signed.json");
  for (const oldVersion of ["0.8.0", "0.8.0-beta.49"]) {
    const url = `https://github.com/serhatandic/kuvo/releases/download/v0.8.0/box-${oldVersion}.tar.gz`;
    fs.writeFileSync(frozen, envelope({ ...old, version: oldVersion, pack: { ...oldPack("old"), url } }));
    assert.throws(() => run(process.execPath, ["scripts/sign-box.mjs", "--schedule", frozen],
      { KUVO_BOX_SIGNING_KEY: key }), /frozen release/);
  }
  const bridge = envelope({ ...old, version: "0.8.0-beta.49", pack: oldPack("box-0.8.0-beta.49.tar.gz") });
  const gateway = path.join(stage, "gateway/boxes.json");
  fs.writeFileSync(gateway, envelope({ ...old, version: "0.8.0", launch: "rust", bridge, pack: oldPack("box-0.8.0.tar.gz"),
    packs: Object.fromEntries(targets.map(target => [target, oldPack(`box-0.8.0-${target}.tar.gz`)])) }));
  const pins = path.join(root, "release-gateway.json");
  fs.writeFileSync(pins, JSON.stringify({ version: "0.8.0", files: {
    "boxes.json": { size: fs.statSync(gateway).size, sha256: sum(gateway) }, "appcast.xml": { size: 1, sha256: "a".repeat(64) },
  } }));
  const sign = (file = primary) => run(process.execPath, ["scripts/sign-box.mjs", version, file, `${at}/${path.basename(file)}`, "--rust-packs", "--gateway", gateway],
    { KUVO_BOX_SIGNING_KEY: key, KUVO_BOX_SPREADS: "1", RELEASE_GATEWAY: pins });
  // Use the release driver's cached, pinned gateway and its real choice of files and URLs.
  fs.writeFileSync(path.join(root, "address"), "https://test.invalid");
  fs.writeFileSync(path.join(root, "test-keys"), "");
  run("bash", ["-c", `
    source scripts/release.sh status 0.8.1 --test "$HOME"
    release_key() { printf '%s' "$TEST_KEY"; }
    curl() { exit 1; }
    sign_packs
  `], { BUILD_HOME: root, TEST_KEY: key });
  const record = JSON.parse(fs.readFileSync(path.join(carried, "boxes.json")));
  fs.mkdirSync(release);
  for (const name of fs.readdirSync(carried)) {
    if (name !== "boxes.json") fs.copyFileSync(path.join(carried, name), path.join(release, name));
  }
  fs.copyFileSync(gateway, path.join(release, "boxes.json"));
  const signedBytes = Buffer.from(record.manifest, "base64");
  assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), signedBytes]),
    crypto.createPublicKey(privateKey), Buffer.from(record.signature, "base64")));
  const manifest = JSON.parse(signedBytes);
  const immediate = body => {
    assert.equal(Object.hasOwn(body, "switchAt"), false);
    assert.ok(Number.isFinite(Date.parse(body.released)));
  };
  immediate(manifest);
  assert.equal(manifest.launch, "rust");
  // (A release after 0.8.0: box/2, which no reader before 0.8.0 takes, requiring 0.8.0 run first.)
  assert.equal(manifest.kuvo, "box/2");
  assert.equal(manifest.requires, "0.8.0");
  assert.equal(manifest.spreads, true);
  assert.equal(manifest.pack.url, at + "/" + path.basename(primary));
  assert.equal(manifest.bridge, bridge);
  assert.deepEqual(manifest.pack, manifest.packs["aarch64-apple-darwin"]);
  assert.equal(fs.readdirSync(release).filter(file => file.endsWith(".tar.gz")).length, 6);
  for (const target of targets) assert.equal(manifest.packs[target].sha256, sum(path.join(release, `box-${version}-${target}.tar.gz`)));
  // The installed apps, built round that release, are named in it afterwards; publishing keeps them.
  const signed = path.join(release, "boxes-current.json"), again = (...args) => {
    const said = run(process.execPath, ["scripts/sign-box.mjs", ...args], { KUVO_BOX_SIGNING_KEY: key });
    const bytes = Buffer.from(JSON.parse(said).manifest, "base64");
    assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), crypto.createPublicKey(privateKey), Buffer.from(JSON.parse(said).signature, "base64")));
    fs.writeFileSync(signed, said);
    return JSON.parse(bytes);
  };
  fs.writeFileSync(signed, JSON.stringify(record));
  // (As far as a program says whose it is.)
  const elf = target => Buffer.concat([Buffer.from("\x7fELF", "latin1"), Buffer.alloc(14), Buffer.from([target.startsWith("aarch64") ? 0xb7 : 0x3e, 0]), Buffer.from(target)]);
  const pe = target => { const file = Buffer.alloc(0x50); file.write("MZ"); file.writeUInt32LE(0x40, 0x3c); file.write("PE\0\0", 0x40); file.writeUInt16LE(target.startsWith("aarch64") ? 0xaa64 : 0x8664, 0x44); return file; };
  const commit = "0123456789abcdef0123456789abcdef01234567";
  const packed = (target, { program = target, from = commit, to = release } = {}) => {
    const folder = fs.mkdtempSync(path.join(root, "app-"));
    const files = target.includes("windows") ? { "kuvo.exe": pe(program), "launcher.exe": pe(program) } : { kuvo: elf(program), launcher: "#!/bin/sh", "kuvo.png": "a picture", "box-release/kuvo-install": "#!/bin/sh" };
    for (const [name, bytes] of Object.entries(files)) {
      fs.mkdirSync(path.dirname(path.join(folder, name)), { recursive: true });
      fs.writeFileSync(path.join(folder, name), bytes);
    }
    fs.writeFileSync(path.join(folder, "built-from"), "not a part of it");
    const pack = run(process.execPath, ["scripts/app-pack.mjs", target, version, folder, to, from]).trim();
    assert.deepEqual(run("tar", ["-tzf", pack]).trim().split("\n"), Object.keys(files).map(name => path.basename(name)));
    return { target, pack, unpacked: Object.values(files).reduce((sum, bytes) => sum + bytes.length, 0) };
  };
  const apps = targets.filter(target => !target.includes("apple")).map(target => packed(target));
  const all = apps.map(app => app.pack);
  const { apps: named, ...rest } = again("--apps", signed, "https://test.invalid/v9", ...all);
  assert.deepEqual(rest, manifest, "nothing else in it changes");
  assert.deepEqual(named, Object.fromEntries(apps.map(({ target, pack, unpacked }) => [target, { url: `https://test.invalid/v9/app-${version}-${target}.tar.gz`, sha256: sum(pack), size: fs.statSync(pack).size, unpacked }])));
  const bundle = path.join(root, "Kuvo.app/Contents");
  fs.mkdirSync(path.join(bundle, "MacOS"), { recursive: true });
  fs.writeFileSync(path.join(bundle, "Info.plist"), "test");
  fs.writeFileSync(path.join(bundle, "MacOS/kuvo"), "test");
  const zip = path.join(release, "app-0.8.1-aarch64-apple-darwin.zip");
  execFileSync("zip", ["-qr", zip, "Kuvo.app"], { cwd: root, env });
  fs.writeFileSync(zip + ".built-from", commit);
  const staged = again("--apps", signed, at, ...all, zip);
  immediate(staged);
  const repair = path.join(release, "boxes-release.json");
  fs.copyFileSync(signed, repair);
  const live = again("--schedule", signed);
  immediate(live);
  fs.writeFileSync(path.join(stage, "meta.json"), JSON.stringify({ test: true, testKeys: { release: record.key } }));
  run(process.execPath, ["scripts/release-check.mjs", "scheduled", signed, repair, stage]);
  assert.deepEqual(live.apps, staged.apps);
  assert.equal(Object.keys(live.apps).length, 5);
  assert.equal(live.bridge, bridge);
  const later = path.join(release, "later.json");
  fs.writeFileSync(later, envelope({ ...live, switchAt: "2099-01-01T00:00:00Z" }));
  assert.throws(() => again("--schedule", later), /switchAt/);
  assert.throws(() => again("--apps", later, at, ...all, zip), /switchAt/);
  if (process.env.KUVO_TEST_RELEASE_READER) {
    const result = run(process.env.KUVO_TEST_RELEASE_READER, ["--exact", "hop::from_confirmed_0_8_0", "--nocapture"],
      { KUVO_TEST_RELEASE_MEDIA: release, KUVO_TEST_RELEASE_KEY: record.key });
    assert.match(result, /hop::from_confirmed_0_8_0 \.\.\. ok/);
  }
  // Intel Mac is packed after the unsigned checks. Even when both signatures
  // and the pack digest agree, the keeper must be able to unpack the result.
  const target = "x86_64-apple-darwin";
  const dir = path.join(stage, "release");
  const unpacked = path.join(stage, "packs", target, "extracted");
  const pack = path.join(dir, `box-${version}-${target}.tar.gz`);
  fs.mkdirSync(dir);
  fs.writeFileSync(path.join(stage, "meta.json"), JSON.stringify({ version, commit, address: "https://test.invalid", test: true, testKeys: { release: record.key } }));
  const contents = JSON.parse(fs.readFileSync(path.join(unpacked, "box.json")));
  const helper = "bin/Kuvo Helper.app", program = "Contents/MacOS/Kuvo Helper";
  fs.mkdirSync(path.join(unpacked, helper, "Contents/MacOS"), { recursive: true });
  fs.writeFileSync(path.join(unpacked, helper, program), "helper", { mode: 0o700 });
  contents.bundles = { [helper]: { [program]: sum(path.join(unpacked, helper, program)) } };
  const write = (name, value) => {
    const file = path.join(unpacked, name);
    fs.writeFileSync(file, value, { mode: 0o700 });
    contents.files[name] = sum(file);
  };
  for (const name of ["bin/kuvo-keeper", "bin/kuvo-box"]) write(name, commit);
  const check = () => {
    fs.writeFileSync(path.join(unpacked, "box.json"), JSON.stringify(contents));
    run("tar", ["--format=ustar", "-czf", pack, "-C", unpacked, "."], { COPYFILE_DISABLE: "1" });
    const packs = { ...staged.packs, [target]: { ...staged.packs[target], sha256: sum(pack), size: fs.statSync(pack).size } };
    fs.writeFileSync(path.join(dir, "boxes-release.json"), envelope({ ...staged, packs }));
    fs.writeFileSync(path.join(carried, "boxes.json"), envelope({ ...manifest, packs }));
    // Only this target is staged. Check its verdict separately from the missing files.
    try { run(process.execPath, ["scripts/release-check.mjs", "staged", stage], { RELEASE_GATEWAY: pins }); }
    catch (error) {
      assert.equal(error.status, 1);
      assert.match(error.stderr, /No Kuvo\.dmg/);
      assert.doesNotMatch(error.stderr, /Error:|signature doesn't hold/);
      return error.stderr.split("\n").filter(line => line.includes(target)).join("\n");
    }
    assert.fail("accepted a partial release");
  };
  assert.equal(check(), "");
  const marker = "bin/box-version";
  fs.unlinkSync(path.join(unpacked, marker));
  delete contents.files[marker];
  assert.match(check(), /bin\/box-version/);
  write(marker, "0.8.0");
  assert.match(check(), /bin\/box-version/);
  write(marker, version);
  contents.formatVersion = 2;
  assert.match(check(), /box\.json/);
  contents.formatVersion = 1;
  contents.bundles[helper][program] = "0".repeat(64);
  assert.match(check(), /Kuvo Helper/);
  contents.bundles[helper][program] = sum(path.join(unpacked, helper, program));
  delete contents.files["bin/kuvo-start"];
  fs.unlinkSync(path.join(unpacked, "bin/kuvo-start"));
  assert.match(check(), /bin\/kuvo-start/);
  write("bin/kuvo-start", "start");
  fs.symlinkSync("kuvo-start", path.join(unpacked, "bin/link"));
  assert.match(check(), /bin\/link/);
  fs.unlinkSync(path.join(unpacked, "bin/link"));
  assert.equal(check(), "");
  delete contents.files["bin/kuvo-box"];
  assert.match(check(), /bin\/kuvo-box/);

  // What isn't this release's apps is never signed.
  const other = fs.mkdtempSync(path.join(root, "other-"));
  const refused = (packs, why, at = "https://test.invalid", ...more) => assert.throws(() => again("--apps", signed, at, ...packs, ...more), why);
  // Reject an oversized download before reading a gigabyte into memory.
  const mac = path.join(other, `app-${version}-aarch64-apple-darwin.zip`);
  fs.writeFileSync(mac, "");
  fs.truncateSync(mac, 1_000_000_001);
  refused([mac], /larger than a computer takes/);
  // A computer still on beta.65 skips an app over 300 MB, whatever release it updates to.
  fs.truncateSync(mac, 300_000_001);
  refused([mac], /over the 300 MB computers on 0.8.0-beta.65 take/);
  fs.rmSync(mac);
  fs.copyFileSync(all[0], path.join(other, `app-9.0.0-${apps[0].target}.tar.gz`));
  refused([path.join(other, `app-9.0.0-${apps[0].target}.tar.gz`)], /isn't an app of 0.8.1/);
  refused(all.slice(1), /No app for x86_64-unknown-linux-musl/);
  assert.deepEqual(Object.keys(again("--apps", signed, "https://test.invalid", all[1], "--some").apps), [apps[1].target]);
  refused([packed(apps[0].target, { from: "f".repeat(40), to: other }).pack, ...all.slice(1)], /aren't from one commit/);
  refused([packed(apps[0].target, { program: "aarch64", to: other }).pack, ...all.slice(1)], /isn't a program for x86_64-unknown-linux-musl/);
  refused([...all.slice(0, 3), packed(apps[3].target, { program: "x86_64", to: other }).pack], /isn't a program for aarch64-pc-windows-gnullvm/);
  refused(all, /over HTTPS/, "http://test.invalid");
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
  assert.throws(() => sign(path.join(release, "box-0.8.1.tar.gz")), /primary Rust pack/);
  fs.appendFileSync(gateway, " ");
  assert.throws(sign, /pinned/);
});

test("a box pack is signed only as large as the computers it's for take", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-pack-weight-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const key = crypto.generateKeyPairSync("ed25519").privateKey.export({ type: "pkcs8", format: "pem" });
  const box = path.join(root, "box.json"), pack = path.join(root, "box.tar.gz");
  const sign = (version, size, unpacked) => {
    fs.writeFileSync(box, JSON.stringify({ version, launch: "rust" }));
    // (A gzip file ends with its size unpacked.)
    const end = Buffer.alloc(4);
    end.writeUInt32LE(unpacked);
    fs.writeFileSync(pack, "");
    fs.truncateSync(pack, size - 4);
    fs.appendFileSync(pack, end);
    execFileSync(process.execPath, ["scripts/sign-box.mjs", version, box, "https://test.invalid/box.tar.gz", box,
      ...targets.flatMap(target => ["--target", target, pack, "https://test.invalid/box.tar.gz"])], { cwd: repo, env: { PATH: process.env.PATH, KUVO_BOX_SIGNING_KEY: key }, stdio: "pipe" });
  };
  const refused = (...given) => assert.throws(() => sign(...given), /box\.tar\.gz is larger than a computer takes/);
  // Computers before 0.8.0-beta.105 take up to 100 MB, unpacked 500 MB, and 0.8.0 still goes to them.
  sign("0.8.0", 100_000_000, 500_000_000);
  refused("0.8.0", 100_000_001, 500_000_000);
  refused("0.8.0", 100_000_000, 500_000_001);
  sign("0.8.1", 100_000_001, 500_000_001);
  refused("0.8.1", 1_000_000_001, 1);
  refused("0.8.1", 1000, 3_000_000_001);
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
