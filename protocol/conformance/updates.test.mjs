// The update command admits only signed manifests and checks the selected pack before staging.
// Each scenario uses freshly generated test signing keys and isolated local packs.
import { releasedFixture } from "./released-pack.mjs";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash, createHmac, createPrivateKey, createPublicKey, generateKeyPairSync, sign } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Worker } from "node:worker_threads";
import { gzipSync } from "node:zlib";

import { boxBinary, boxCommand, helperFixtureKeeper, isolatedEnv, launch, localRelay, openLine, readJSON, relayAddress, request, scratch, startBox, typescriptRuntime, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { askFirst, canUse, claudeEnvironment, headers, heldClaude, holderRecords, result, seedSession, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { seedLongOutputHistory } from "./output-history.mjs";
import { sessionOf } from "./engine.mjs";
import "./update-helper.mjs";
import { digest, encode, engineFeed, envelope, keypair, linuxInstallMedia, target, targets } from "./install-media.mjs";
import { onWsl, windowsSide, wslSession } from "./wsl-side.mjs";

const { peerTransferMs, keeperTrialMs } = readJSON(new URL("../../box/resources/shared/fleet-timing.json", import.meta.url));
const releaseReturnMs = peerTransferMs + keeperTrialMs;
const firstPreparationMs = 90_000;
const leaseElectionMs = 30_000;
const failoverTestMs = firstPreparationMs + leaseElectionMs + keeperTrialMs + releaseReturnMs;
const bridgeTestMs = firstPreparationMs + 2 * keeperTrialMs + 2 * releaseReturnMs;


function privateWindowsHome(home) {
  if (process.platform !== "win32") return;
  fs.mkdirSync(home, { recursive: true });
  const command = Buffer.from(`
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $acl = New-Object System.Security.AccessControl.DirectorySecurity
    $acl.SetSecurityDescriptorSddlForm(('O:{0}D:P(A;OICI;FA;;;{0})' -f $sid))
    Set-Acl -LiteralPath $env:KUVO_FIXTURE_HOME -AclObject $acl -ErrorAction Stop
  `, "utf16le").toString("base64");
  const done = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand", command], {
    env: { ...process.env, KUVO_FIXTURE_HOME: home },
    encoding: "utf8", timeout: 15000,
  });
  assert.equal(done.status, 0, done.error?.message ?? done.stderr);
}

function box(t) {
  const binary = boxBinary();
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, "update-home");
  const release = path.join(root, "release");
  const key = keypair();
  if (!binary.typescript) privateWindowsHome(home);
  write(path.join(home, "bin/box-version"), "0.8.0-beta.1\n");
  const body = {
    kuvo: "box/1", version: "0.8.0", engine: "2.2.6",
    spreads: true, pack: { url: "https://example.invalid/box.tar.gz", sha256: digest("pack") },
  };
  function update(signed, pack = "pack", implementation = binary) {
    write(path.join(release, "boxes.json"), JSON.stringify(signed));
    write(path.join(release, "box.tar.gz"), pack);
    const args = ["update", "--phase", "prepare", "--from", release, "--key", key.key];
    const run = spawnSync(implementation.typescript ? typescriptRuntime() : implementation.file,
      implementation.typescript ? [`--config=${process.platform === "win32" ? "NUL" : "/dev/null"}`, "--no-env-file", implementation.file, ...args] : args, {
        cwd: home, env: { ...env, KUVO_HOME: home, BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
        encoding: "utf8", timeout: 90000,
      });
    if (run.error) throw run.error;
    assert.equal(run.status, 0, run.stdout + run.stderr);
    return JSON.parse(run.stdout);
  }
  return { binary, home, release, key, body, update, env: { ...env, KUVO_HOME: home } };
}

test("an update from a stranger or with a changed signature cannot stage code", t => {
  const { home, key, body, update } = box(t);
  const untrusted = keypair();
  assert.deepEqual(update(envelope(body, untrusted)), {
    result: "failed", message: "It isn't signed with a key this machine trusts.",
  });
  assert.deepEqual(update(envelope(body, untrusted, key.key)), {
    result: "failed", message: "Its signature doesn't match.",
  });
  const edited = envelope(body, key);
  edited.manifest = encode({ ...body, version: "0.9.0" }).toString("base64");
  assert.deepEqual(update(edited), { result: "failed", message: "Its signature doesn't match." });
  assert.equal(fs.existsSync(path.join(home, "versions")), false);
  assert.equal(fs.existsSync(path.join(home, "run/fleet-ready.json")), false);
});

test("the signed digest rejects a changed pack and preserves the selected release", t => {
  const { home, key, body, update } = box(t);
  assert.deepEqual(update(envelope(body, key), "different bytes"), {
    result: "failed", version: "0.8.0", message: "The release's files aren't what it says.",
  });
  assert.equal(fs.readFileSync(path.join(home, "bin/box-version"), "utf8"), "0.8.0-beta.1\n");
  assert.equal(fs.existsSync(path.join(home, "run/fleet-ready.json")), false);
});

test("an update cannot move to an earlier release or spread a private build", t => {
  const { home, key, body, update } = box(t);
  assert.deepEqual(update(envelope({ ...body, version: "0.7.2" }, key)), {
    result: "current", version: "0.8.0-beta.1",
  });
  assert.deepEqual(update(envelope({ ...body, spreads: false }, key)), {
    result: "failed", message: "This release cannot be shared with your setup.",
  });
  const installed = "0.10.0-beta.10";
  write(path.join(home, "bin/box-version"), installed + "\n");
  write(path.join(home, "updates/installed.json"), encode({
    formatVersion: 1, version: installed, sha256: digest("the installed pack"), files: {},
  }));
  for (const version of ["0.9.99", "0.10.0-beta.9", installed]) {
    assert.deepEqual(update(envelope({ ...body, version }, key)), {
      result: "current", version: installed,
    });
  }
});

test("the resident retires only expired legacy engine backup copies", { timeout: 30000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("The TypeScript own-home Helper reference checks the same retention.");
  const { computer, relay } = await bench(t);
  const here = await computer("Backup retention");
  const { home } = here;
  seedPeerSetup(home, relay.url, 2); // A member must sweep without checking the feed itself.
  write(path.join(home, "bin/box-version"), "0.8.0\n");
  const backup = path.join(home, "updates/backups");
  const old = path.join(backup, "2026-10-16-2.1.0-to-2.2.6");
  const fresh = path.join(backup, "2026-10-29-2.2.5-to-2.2.6");
  const retired = path.join(backup, ".retired-engine-backup-interrupted");
  const rollback = path.join(home, "updates/rollback/files");
  const outside = path.join(here.env.HOME, "outside-backup");
  for (const [folder, data] of [[old, "old"], [fresh, "fresh"], [retired, "retired"], [rollback, "rollback"], [outside, "outside"]]) {
    write(path.join(folder, "opencode.db"), data);
  }
  const expired = new Date(Date.now() - 31 * 86_400_000);
  const recent = new Date(Date.now() - 29 * 86_400_000);
  for (const folder of [old, rollback, outside]) fs.utimesSync(folder, expired, expired);
  fs.utimesSync(fresh, recent, recent);
  const link = path.join(backup, "old-link");
  if (process.platform !== "win32") {
    fs.symlinkSync(outside, link, "dir");
    fs.lutimesSync(link, expired, expired);
  }
  const child = here.start(binary); // Retention is independent of the release feed worker.
  await child.ready();
  await until(() => fs.readdirSync(backup).every(name => name === path.basename(fresh)),
    () => `the expired backup copies and their retired folders should be gone\n${child.log()}`);
  assert.equal(fs.existsSync(old) || fs.existsSync(retired) || fs.existsSync(link), false);
  assert.deepEqual(fs.readdirSync(backup), [path.basename(fresh)]);
  assert.equal(fs.readFileSync(path.join(fresh, "opencode.db"), "utf8"), "fresh");
  assert.equal(fs.readFileSync(path.join(rollback, "opencode.db"), "utf8"), "rollback");
  assert.equal(fs.readFileSync(path.join(outside, "opencode.db"), "utf8"), "outside");
});

test("legacy backup cleanup does not follow a linked backup directory", { timeout: 30000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Checks native footprint containment.");
  const { computer } = await bench(t);
  const here = await computer("Linked backup folder");
  const { home } = here;
  write(path.join(home, "bin/box-version"), "0.8.0\n");
  const outside = path.join(here.env.HOME, "outside-backups"), old = path.join(outside, "earlier-data");
  write(path.join(old, "opencode.db"), "outside the backup folder");
  const expired = new Date(Date.now() - 31 * 86_400_000);
  fs.utimesSync(old, expired, expired);
  const linked = path.join(home, "updates/backups");
  fs.mkdirSync(path.dirname(linked), { recursive: true });
  fs.symlinkSync(outside, linked, process.platform === "win32" ? "junction" : "dir");
  const key = keypair();
  const feed = createServer((_req, res) => res.writeHead(404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const child = here.start(binary, { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key });
  await child.ready();
  const state = path.join(home, "run/update.json");
  await until(() => fs.existsSync(state) && readJSON(state).round, "the normal release round should run");
  assert.ok(fs.lstatSync(linked).isSymbolicLink());
  assert.equal(fs.readFileSync(path.join(old, "opencode.db"), "utf8"), "outside the backup folder");
});

test("the Mac Helper's foreground resident waits for its keeper's trial verdict and restarts on the selected release", { timeout: releaseReturnMs + firstPreparationMs }, t => macHelperRelease(t));

test("the disposable Mac Helper itself restarts the foreground resident after a signed release switch", { timeout: releaseReturnMs + firstPreparationMs }, t => {
  const swift = process.env.KUVO_UPDATE_HELPER_BIN;
  if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
  return macHelperRelease(t, swift);
});

test("a replaced signed Mac Helper leaves for its selected bundle and the next Helper confirms", { timeout: releaseReturnMs + firstPreparationMs }, t => {
  const swift = process.env.KUVO_UPDATE_HELPER_BIN;
  if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
  return macHelperRelease(t, swift, true);
});

async function macHelperRelease(t, swift, renew = false) {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "darwin") return t.skip("This is the Mac Helper's native foreground resident.");
  const { computer, relay } = await bench(t);
  const here = await computer("Helper signed switch");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  write(path.join(home, "box/kind"), "mac\n");
  const previous = "0.8.0-beta.1", current = "0.8.0", next = "0.8.1", engineVersion = "2.2.6";
  const old = `versions/${previous}-111111111111/bin`, selected = `versions/${current}-222222222222/bin`;
  const helperBundle = path.join(here.env.HOME, "debug-helper", "Kuvo Helper.app");
  const executable = "Contents/MacOS/Kuvo Helper";
  const helperID = "run.kuvo.code.updatetrial.box";
  const signHelper = build => {
    write(path.join(helperBundle, executable), fs.readFileSync(swift), { mode: 0o700 });
    write(path.join(helperBundle, "Contents/Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
  <plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>${helperID}</string>
  <key>CFBundleExecutable</key><string>Kuvo Helper</string>
  <key>CFBundleName</key><string>Kuvo Helper</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>${build}</string>
  <key>KuvoHelperRenews</key><true/>
  </dict></plist>`);
    const signedHelper = spawnSync("/usr/bin/codesign", ["--force", "--sign", "-", "--identifier", helperID, helperBundle], { env: here.env, encoding: "utf8" });
    assert.equal(signedHelper.status, 0, signedHelper.stderr);
    return Object.fromEntries([executable, "Contents/Info.plist", "Contents/_CodeSignature/CodeResources"].map(name => [name, digest(fs.readFileSync(path.join(helperBundle, name)))]));
  };
  let bundleFiles = swift && signHelper(1);
  const native = fs.readFileSync(binary.file);
  const keeperSource = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", engineVersion);
  const starter = swift ? helperFixtureKeeper(keeperSource) : keeperSource;
  const setsid = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url));
  const packFiles = version => ({ "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n"),
    "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid });
  const writeTree = (folder, version) => {
    const files = packFiles(version);
    for (const [name, bytes] of Object.entries(files)) write(path.join(folder, name), bytes, { mode: 0o700 });
    fs.mkdirSync(path.join(folder, "bin/opencode-plugins"), { recursive: true });
    if (swift) fs.cpSync(helperBundle, path.join(folder, "bin/Kuvo Helper.app"), { recursive: true });
    write(path.join(folder, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])),
      ...(bundleFiles && { bundles: { "bin/Kuvo Helper.app": bundleFiles } }) }));
  };
  writeTree(path.join(home, path.dirname(old)), previous);
  writeTree(path.join(home, path.dirname(selected)), current);
  fs.symlinkSync(selected, path.join(home, "bin"), "dir");
  write(path.join(run, "previous"), old + "\n");
  write(path.join(run, "engine.json"), encode({ ...here.engine.record, version: engineVersion }));
  const backup = path.join(home, "updates/backups/2026-10-16-2.2.5-to-2.2.6");
  const rollback = path.join(home, "updates/rollback/files/engine-before");
  write(path.join(backup, "opencode.db"), "old data copy");
  write(rollback, "the trial's saved data");
  const expired = new Date(Date.now() - 31 * 86_400_000);
  fs.utimesSync(backup, expired, expired);
  const release = path.join(here.env.HOME, "release"), tree = path.join(release, "tree");
  if (renew) bundleFiles = signHelper(2);
  writeTree(tree, next);
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const key = keypair();
  let offered = false, signed, checks = 0;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") {
      checks++;
      return offered ? res.end(signed) : res.writeHead(404).end();
    }
    if (req.url === "/next.tar.gz" && offered) return res.end(packBytes);
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/next.tar.gz`, sha256: digest(packBytes) };
  signed = encode(envelope({ kuvo: "box/1", version: next, engine: engineVersion, spreads: true, launch: "rust", pack,
    packs: { [target]: pack }, darwin: { [process.arch === "arm64" ? "aarch64" : "x86_64"]: engine.build } }, key));
  const tools = path.join(here.env.HOME, "tools");
  write(path.join(tools, "launchctl"), '#!/bin/sh\ntouch "$HOME/launchd-contacted"\nexit 1\n', { mode: 0o700 });
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const env = { ...here.env, HOME: here.env.HOME, KUVO_HOME: home, PATH: `${tools}:${here.env.PATH}`,
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEP_ROUND: "1", KUVO_TEST_UNINSTALL_TOOLS: tools };
  const shell = path.join(home, "bin/kuvo-start");
  const startHelperChild = () => {
    const child = launch("/bin/sh", [shell, "serve"], env, home);
    child.child.stdin.write(JSON.stringify({ password: "fixture-helper", renews: true }) + "\n");
    return child;
  };
  const keychain = path.join(here.env.HOME, "fixture.keychain-db");
  const password = "temporary-keychain-fixture";
  const security = (...args) => spawnSync("/usr/bin/security", args, { env, stdio: "ignore" });
  const startRealHelper = () => launch(path.join(home, "bin/Kuvo Helper.app", executable), ["keep", "--home", home, "--test-keychain", keychain, "--test-keychain-password", password, "--test-look-every", "0.2"], env, home);
  let keychainCreated = false, helperChild, judge;
  const serve = path.join(run, "serve.json");
  const diagnostics = () => `the Helper's foreground child did not answer\n${helperChild?.log()}\n${fs.existsSync(path.join(run,"serve.log")) ? fs.readFileSync(path.join(run,"serve.log"),"utf8").slice(-3000) : ""}`;
  const ready = earlier => until(async () => {
    if (helperChild.child.exitCode !== null) throw new Error(diagnostics());
    try {
      const record = readJSON(serve);
      if (record.pid === earlier || (!swift && record.pid !== helperChild.child.pid)) return false;
      return (await request(record, "GET", "kuvo/info")).status === 200 && record;
    } catch { return false; }
  }, diagnostics, 25000);
  try {
    if (swift) {
      // A debug Helper uses only this explicit disposable keychain, with no launchd job.
      assert.equal(security("create-keychain", "-p", password, keychain).status, 0);
      keychainCreated = true;
      if (renew) {
        // Two ad-hoc fixture signatures have different designated requirements.
        // Trust precisely these two builds in the disposable keychain, as a
        // release's signing identity lets the next signed Helper read its keys.
        // No production entitlement or Keychain ACL is changed.
        const beforeBundle = path.join(home, selected, "Kuvo Helper.app");
        const nextBundle = path.join(tree, "bin/Kuvo Helper.app");
        const requirement = bundle => {
          const said = spawnSync("/usr/bin/codesign", ["-d", "-r-", bundle], { env, encoding: "utf8" });
          assert.equal(said.status, 0, said.stderr);
          const rule = said.stdout.match(/^#? *designated => .+$/m)?.[0];
          assert.ok(rule, "the signed fixture has a designated requirement");
          return rule;
        };
        assert.notEqual(requirement(beforeBundle), requirement(nextBundle));
        const trusted = ["-T", beforeBundle, "-T", nextBundle];
        const fileKey = JSON.stringify({ key: Buffer.alloc(32, 4).toString("base64url"), generations: {} });
        for (const [service, account, secret] of [
          ["phone-link", "key", "k".repeat(32)], ["phone-link", "secret", "s".repeat(32)],
          ["phone-link", "sign", "g".repeat(32)], ["vault", "files", fileKey],
        ]) {
          assert.equal(security("add-generic-password", "-s", `${helperID}.${service}`, "-a", account, "-w", secret, ...trusted, keychain).status, 0);
        }
      }
      write(path.join(run, "helper-fixture.env"), ["KUVO_SANDBOX=off", "RUST_BACKTRACE=1", "KUVO_TEST_KEEP_ROUND=1", `KUVO_TEST_RELAY=${relay.url}`, `KUVO_RELAY_URL=${relay.url}`, `KUVO_TEST_RELEASE_FEED=${url}/boxes.json`, `KUVO_TEST_RELEASE_KEY=${key.key}`, `KUVO_TEST_UNINSTALL_TOOLS=${tools}`].join("\n") + "\n");
      helperChild = startRealHelper();
    } else {
      helperChild = startHelperChild();
    }
    const before = await ready();
    const identity = renew && (await request(before, "GET", "kuvo/setup")).json.you?.key;
    if (renew) assert.ok(identity, "the first Helper must supply its fixture link identity");
    await until(() => !fs.existsSync(backup), "the old data copy should go while the Helper's resident answers");
    assert.equal(fs.readFileSync(rollback, "utf8"), "the trial's saved data");
    if (!swift) {
      assert.equal(fs.readFileSync(path.join(run, "previous"), "utf8").trim(), old);
      judge = launch("/bin/sh", [shell, "keep"], env, home);
    }
    await until(() => fs.existsSync(path.join(run, "box.pid")), diagnostics);
    await until(() => !fs.existsSync(path.join(run, "previous")), () => "the separate shell guard must confirm\n" + diagnostics(), keeperTrialMs);
    assert.equal(readJSON(serve).pid, before.pid);
    const state = path.join(run, "update.json");
    await until(() => checks > 0 && fs.existsSync(state) && readJSON(state).round,
      "the first automatic 404 check should finish after trial confirmation");
    offered = true;
    const manual = await request(before, "POST", "kuvo/update", { now: true });
    assert.equal(manual.status, 202, manual.text);
    const nextTarget = `versions/${next}-${pack.sha256.slice(0,12)}/bin`;
    await until(() => fs.readlinkSync(path.join(home, "bin")) === nextTarget, "the signed switch should select the next native release", releaseReturnMs);
    if (renew) {
      const prior = helperChild.child.pid;
      await until(() => helperChild.child.exitCode !== null || helperChild.child.signalCode !== null,
        "the old Helper must leave for the newly selected signed bundle", keeperTrialMs);
      assert.equal((await helperChild.exited).code, 75, diagnostics());
      // What launchd would do for a nonzero exit, only in this fixture.
      helperChild = startRealHelper();
      assert.notEqual(helperChild.child.pid, prior);
    } else if (!swift) {
      const exited = await helperChild.exited;
      assert.equal(exited.code, 0, JSON.stringify(exited));
      helperChild = startHelperChild();
    }
    const after = await ready(before.pid);
    assert.notEqual(after.pid, before.pid);
    if (renew) assert.equal((await request(after, "GET", "kuvo/setup")).json.you?.key, identity);
    await until(() => !fs.existsSync(path.join(run, "previous")), "the independent guard confirms the restarted Helper resident", keeperTrialMs);
    const settled = await until(async () => {
      const status = (await request(after, "GET", "kuvo/update")).json;
      return status.last?.result === "updated" && status;
    }, "the confirmed release must have a saved outcome");
    assert.equal(settled.version, next);
    assert.deepEqual(settled.last, { at: settled.last.at, result: "updated", from: current, to: next });
    if (swift) {
      assert.equal(helperChild.child.exitCode, null, "the selected Helper stays to supervise its own resident");
      // Launchd would stop exactly this Helper with SIGTERM; no real job is involved.
      helperChild.child.kill("SIGTERM");
    } else {
      helperChild.child.stdin.end();
    }
    assert.equal((await helperChild.exited).code, 0, diagnostics());
    await until(() => !fs.existsSync(serve), "the exited foreground resident must retire its rendezvous");
    assert.equal(fs.existsSync(path.join(here.env.HOME, "launchd-contacted")), false);
  } finally {
    write(path.join(run, "off"), "");
    await helperChild?.stop();
    await judge?.stop();
    if (keychainCreated) assert.equal(security("delete-keychain", keychain).status, 0);
  }
}

// A Claude turn waiting on its question carries on across a signed Rust-to-Rust switch, whichever
// keeper runs the box: Kuvo Helper on a Mac (its stand-in, as above), the shell keeper on Linux, or
// `kuvo-box keep` on native Windows (here on this system's own release folders).
for (const keeper of ["helper", "shell", "rust"]) {
  test(`a Claude turn waiting on its question carries on across a signed switch under ${{ helper: "Kuvo Helper", shell: "the shell keeper", rust: "kuvo-box keep" }[keeper]}`,
    { timeout: releaseReturnMs + firstPreparationMs }, t => heldAcrossSwitch(t, keeper));
}

async function heldAcrossSwitch(t, keeper) {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "darwin") return t.skip("A signed switch of the native box, with the Mac's engine build.");
  const { computer, relay } = await bench(t);
  const here = await computer(`Held across a ${keeper} switch`);
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  if (keeper === "helper") write(path.join(home, "box/kind"), "mac\n");
  const current = "0.8.0", next = "0.8.1", engineVersion = "2.2.6";
  const selected = `versions/${current}-222222222222/bin`;
  const native = fs.readFileSync(binary.file);
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", engineVersion);
  const setsid = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url));
  const writeTree = (folder, version) => {
    const files = { "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n"), "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid };
    for (const [name, bytes] of Object.entries(files)) write(path.join(folder, name), bytes, { mode: 0o700 });
    fs.mkdirSync(path.join(folder, "bin/opencode-plugins"), { recursive: true });
    write(path.join(folder, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])) }));
  };
  writeTree(path.join(home, path.dirname(selected)), current);
  if (keeper === "rust") write(path.join(home, "active-release"), selected + "\n");
  else fs.symlinkSync(selected, path.join(home, "bin"), "dir");
  write(path.join(run, "engine.json"), encode({ ...here.engine.record, version: engineVersion }));
  const release = path.join(here.env.HOME, "release"), tree = path.join(release, "tree");
  writeTree(tree, next);
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const key = keypair();
  let offered = false, checks = 0;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") { checks++; return offered ? res.end(signed) : res.writeHead(404).end(); }
    if (req.url === "/next.tar.gz" && offered) return res.end(packBytes);
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/next.tar.gz`, sha256: digest(packBytes) };
  const signed = encode(envelope({ kuvo: "box/1", version: next, engine: engineVersion, spreads: true, launch: "rust", pack,
    packs: { [target]: pack }, darwin: { [process.arch === "arm64" ? "aarch64" : "x86_64"]: engine.build } }, key));
  const tools = path.join(here.env.HOME, "tools");
  write(path.join(tools, "launchctl"), '#!/bin/sh\ntouch "$HOME/launchd-contacted"\nexit 1\n', { mode: 0o700 });
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const claude = claudeEnvironment(binary, home, here.env, { turns: true });
  const test = { KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", PATH: `${tools}:${claude.PATH}`, KUVO_TEST_KEEP_ROUND: "1",
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_UNINSTALL_TOOLS: tools };
  const env = { ...claude, ...test, HOME: here.env.HOME, KUVO_HOME: home };
  const session = "ses_claude_held_switch", route = `kuvo/agents/api/session/${session}`;
  seedSession(home, session);
  const questions = [{ question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea" }, { label: "Coffee" }], multiSelect: false }];
  write(path.join(here.env.HOME, "claude-script.json"), JSON.stringify({ "ask me before the update": [
    canUse("q1", "AskUserQuestion", { questions }, "toolu_q1"),
    { reply: "q1", allow: [
      { type: "assistant", message: { id: "m_after", role: "assistant", model: "opus", content: [{ type: "text", text: "After the answer." }] }, parent_tool_use_id: null, session_id: "$SESSION" },
      result(["$UUID"]),
    ] },
  ] }));
  const shell = path.join(home, "bin/kuvo-start");
  const serve = path.join(run, "serve.json");
  let started, judge, resident;
  const residents = [];
  const startHelper = () => {
    const child = launch("/bin/sh", [shell, "serve"], env, home);
    child.child.stdin.write(JSON.stringify({ password: "fixture-helper", renews: true }) + "\n");
    return child;
  };
  const log = () => [started?.log(), judge?.log(), fs.existsSync(path.join(run, "serve.log")) ? fs.readFileSync(path.join(run, "serve.log"), "utf8").slice(-3000) : ""].join("\n");
  const ready = earlier => until(async () => {
    try {
      const record = readJSON(serve);
      if (record.pid === earlier) return false;
      return (await request(record, "GET", "kuvo/info")).status === 200 && record;
    } catch { return false; }
  }, () => `no resident answered\n${log()}`, 30000);
  try {
    if (keeper === "helper") {
      started = startHelper();
      judge = launch("/bin/sh", [shell, "keep"], env, home);
    } else if (keeper === "shell") {
      judge = launch("/bin/sh", [shell, "keep"], env, home);
    } else {
      judge = boxCommand(binary, home, env, relay, ["keep"]);
    }
    const first = await ready();
    residents.push(first.pid);
    const asked = await request(first, "POST", route + "/prompt", { id: "msg_held_switch", text: "ask me before the update" }, headers);
    assert.equal(asked.status, 200, asked.text);
    const forms = async listener => (await request(listener, "GET", route + "/form", undefined, headers)).json?.data ?? [];
    const [question] = await until(async () => { const open = await forms(first); return open.length && open; }, "the turn should be waiting on its question");
    const held = await until(() => heldClaude(home, session), "Claude's holder should be recorded");
    const state = path.join(run, "update.json");
    await until(() => checks > 0 && fs.existsSync(state) && readJSON(state).round, "its first automatic check should finish");
    offered = true;
    const manual = await request(first, "POST", "kuvo/update", { now: true });
    assert.equal(manual.status, 202, manual.text);
    if (keeper === "rust") {
      const nextTarget = `versions/${next}-${pack.sha256.slice(0, 12)}/bin`;
      await until(() => fs.readFileSync(path.join(home, "active-release"), "utf8").trim() === nextTarget, () => `the switch should select ${next}\n${log()}`, releaseReturnMs);
    } else {
      await until(() => fs.readlinkSync(path.join(home, "bin")) === `versions/${next}-${pack.sha256.slice(0, 12)}/bin`, () => `the switch should select ${next}\n${log()}`, releaseReturnMs);
    }
    if (keeper === "helper") {
      // What Kuvo Helper does when its server ends: it starts the selected one.
      assert.equal((await started.exited).code, 0, log());
      started = startHelper();
    }
    const second = await ready(first.pid);
    residents.push(second.pid);
    const kept = await until(() => { const record = heldClaude(home, session); return record?.generation > held.generation && record; },
      () => `the new resident should take up Claude's holder\n${JSON.stringify(heldClaude(home, session))}\n${log()}`, 20000);
    assert.deepEqual([kept.pid, kept.child], [held.pid, held.child]);
    let seen;
    const still = await until(async () => { seen = { forms: await forms(second), rows: await transcript(second, route) }; return seen.forms.find(form => form.id === question.id); },
      () => `its question should still be waiting\n${JSON.stringify(seen).slice(0, 3000)}\n${log()}`, 60000);
    const replied = await request(second, "POST", `${route}/form/${encodeURIComponent(still.id)}/reply`, { answer: { q0: "Tea" } }, headers);
    assert.equal(replied.status, 200, replied.text);
    const rows = await until(async () => { const all = await transcript(second, route); return all.at(-1)?.outcome === "succeeded" && all; },
      () => `the turn should finish after its answer\n${log()}`, 20000);
    assert.deepEqual(rows.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded"]);
    assert.ok(rows.some(row => row.type === "assistant" && row.content?.some(part => part.text === "After the answer.")));
    resident = second;
  } finally {
    write(path.join(run, "off"), "");
    await started?.stop();
    await judge?.stop();
    await stopPids(residents);
    await stopFixtureHolders(home);
  }
  assert.ok(resident);
}

test("a headless computer has its installed version but no local Mac app registration", async t => {
  const { computer } = await bench(t);
  const here = await computer("Headless app status");
  const version = "0.8.0-beta.1";
  write(path.join(here.home, "bin/box-version"), version + "\n");
  const child = here.start();
  const resident = await child.ready();
  for (const [method, body] of [["GET", undefined], ["POST", { desktop: path.join(here.env.HOME, "Kuvo.app") }]]) {
    const answer = await request(resident, method, "kuvo/box/app", body, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 409, answer.text);
    assert.deepEqual(answer.json, { message: "Only Kuvo on a Mac in its own folder has its app register with it." });
  }
  const local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
  assert.deepEqual([local.version, local.kuvo, local.appCheck], [version, version, undefined]);
  await child.stop();
  write(path.join(here.home, "bin/box-version"), "not-a-version\n");
  const unknown = await here.start().ready();
  const row = (await request(unknown, "GET", "kuvo/computers")).json.computers.find(row => row.here);
  assert.deepEqual([row.version, row.kuvo, row.appCheck], [undefined, undefined, undefined]);
});

test("the Mac app registers its desktop and browser authority, keeps them separate, and reports appCheck", { timeout: 45000 }, async t => {
  if (process.platform !== "darwin") return t.skip("Only an own-home Mac has an app.");
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("App registration");
  const { home } = here;
  write(path.join(home, "box/kind"), "mac\n");
  const installed = "0.8.0", desktopVersion = "0.8.0-beta.2";
  write(path.join(home, "bin/box-version"), installed + "\n");
  const desktop = path.join(here.env.HOME, "Kuvo.app");
  const bundle = path.join(here.env.HOME, "Kuvo Code.app");
  const record = path.join(home, "run/app.json"), updating = path.join(home, "run/app-updating");
  const failed = path.join(home, "run/app-open-failed.json"), opening = path.join(home, "run/app-opening.json");
  const tools = { url: "http://127.0.0.1:12345/tools", token: "fixture-tool-token-only" };
  const host = { url: "http://127.0.0.1:12346", password: "fixture-host-password-only" };
  const app = { "x-kuvo-from": "app" }, mac = { "x-kuvo-from": "mac" };
  const start = () => startBox({ binary, home, relay, env: { ...here.env, KUVO_APP_VERSION: desktopVersion }, mac: true });
  let child = start();
  try {
    let resident = await child.ready();
    const read = () => request(resident, "GET", "kuvo/box/app");
    const register = (body, origin = app) => request(resident, "POST", "kuvo/box/app", body, origin);
    const check = async (body, origin, status, message) => {
      const answer = await register(body, origin);
      assert.equal(answer.status, status, answer.text);
      assert.deepEqual(answer.json, { message });
    };
    const empty = { bundle: null, desktop: null, open: false, updating: false, opening: false, failed: null };
    assert.deepEqual((await read()).json, empty);
    await check({ desktop }, {}, 403, "Only Kuvo Code on this Mac registers its app.");
    await check({ desktop }, mac, 403, "Only Kuvo itself says where its desktop app is.");
    for (const invalid of ["Kuvo.app", path.join(here.env.HOME, "Kuvo.txt"), `${here.env.HOME}/../Kuvo.app`, `${here.env.HOME}//Kuvo.app`])
      await check({ desktop: invalid }, app, 400, "Say where the desktop app is: a whole path to it (…/Kuvo.app).");
    await check({}, app, 400, "Say where its tools answer (tools), or that it quits (tools: null).");
    await check("[", app, 400, "Say where its tools answer (tools), or that it quits (tools: null).");
    let events, frames;
    if (!binary.typescript) {
      events = await openLine(resident, "", "kuvo/computers/events");
      t.after(() => events.close());
      frames = events.frames();
      assert.equal((await frames.next()).value.computers.find(row => row.here).appCheck, undefined);
    }
    assert.deepEqual((await register({ desktop: desktop + "/", version: desktopVersion })).json, { ...empty, desktop });
    if (frames) {
      // The desktop actually follows this event line; the new registration is
      // published without waiting for a release-feed check or a new resident.
      let changed;
      do { changed = await frames.next(); assert.equal(changed.done, false); }
      while (changed.value.computers.find(row => row.here).appCheck !== installed);
      events.close();
    }
    let local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
    assert.deepEqual([local.version, local.kuvo, local.appCheck], [desktopVersion, installed, installed]);
    const routeArgs = binary.typescript ? ["box", "route"] : ["route"];
    const routed = async body => {
      const result = await here.command(routeArgs, JSON.stringify({ method: "POST", path: "kuvo/box/app", body, headers: { "x-kuvo-from": "app" } }));
      assert.equal(result.code, 0, result.log);
      return JSON.parse(result.text);
    };
    assert.equal((await routed({ desktop })).status, 403, "box route cannot register the desktop");
    assert.equal((await routed({ tools, host })).status, 403, "box route cannot register host authority");
    assert.equal((await routed({ tools })).status, 200, "box route may say where the browser tools answer");
    await check({ tools: { ...tools, url: "http://example.invalid/tools" } }, app, 400, "Its tools answer on this Mac, at an http address, with a token.");
    await check({ tools: { ...tools, token: "short" } }, app, 400, "Its tools answer on this Mac, at an http address, with a token.");
    for (const address of ["http://localhost:12345/tools", "http://[::1]:12345/tools"]) {
      const loopback = { ...tools, url: address };
      assert.equal((await register({ tools: loopback }, mac)).status, 200);
      assert.deepEqual(readJSON(record).tools, loopback);
    }
    await check({ tools, bundle: "Kuvo Code.app" }, app, 400, "Its bundle is a whole path to the app (…/Kuvo Code.app).");
    await check({ tools, bundle: null }, app, 400, "Its bundle is a whole path to the app (…/Kuvo Code.app).");
    await check({ tools, host }, mac, 403, "Only Kuvo Code itself says where its own host answers.");
    await check({ tools: null, host }, mac, 403, "Only Kuvo Code itself says where its own host answers.");
    await check({ tools, host: { ...host, url: "http://localhost:12346" } }, app, 400, "Its host answers on this Mac (http://127.0.0.1:<port>), with a password.");
    await check({ tools, host: { ...host, url: "http://127.0.0.1:12346/elsewhere" } }, app, 400, "Its host answers on this Mac (http://127.0.0.1:<port>), with a password.");
    const opened = await register({ bundle, tools, host: { ...host, url: host.url + "/" } });
    assert.equal(opened.status, 200, opened.text);
    assert.deepEqual(opened.json, { ...empty, bundle, desktop, open: true });
    const kept = readJSON(record);
    assert.deepEqual({ ...kept, at: 0 }, { bundle, desktop, tools, host, at: 0, desktopVersion });
    assert.equal(typeof kept.at, "number");
    const alternate = path.join(here.env.HOME, "Another Kuvo.app");
    const racing = await Promise.all([register({ desktop: alternate, version: installed }), register({ tools, host })]);
    assert.ok(racing.every(answer => answer.status === 200));
    const combined = readJSON(record);
    assert.deepEqual([combined.desktop, combined.desktopVersion, combined.tools, combined.host], [alternate, installed, tools, host]);
    assert.equal((await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here).appCheck, undefined);
    assert.equal((await register({ desktop, version: desktopVersion })).status, 200);
    const registeredAt = readJSON(record).at;
    write(failed, encode({ at: Date.now(), message: "a browser opening note" }));
    write(updating, String(Date.now()));
    const unchanged = await register({ desktop, version: desktopVersion });
    assert.equal(unchanged.json.open, true);
    assert.equal(unchanged.json.updating, true);
    assert.equal(unchanged.json.failed.message, "a browser opening note");
    assert.equal(readJSON(record).at, registeredAt, "a desktop registration leaves browser authority alone");
    assert.equal((await register({ tools }, mac)).json.open, true);
    assert.equal(fs.existsSync(failed), false);
    assert.equal(fs.existsSync(updating), false);
    assert.equal(readJSON(record).host, null, "a new registration without a host cannot retain an earlier authority");
    assert.equal(readJSON(record).desktop, desktop);
    assert.equal((await register({ tools, host })).status, 200);
    assert.deepEqual((await register({ updating: true }, mac)).json, { ...empty, bundle, desktop, updating: true });
    assert.equal(readJSON(record).tools, null);
    assert.equal(readJSON(record).host, null);
    assert.equal(readJSON(record).desktopVersion, desktopVersion);
    const now = Date.now();
    write(failed, encode({ at: now, message: "fixture opening failed" }));
    write(opening, "");
    assert.equal((await read()).json.opening, true, "the incomplete exclusive opening note still holds its time window");
    write(opening, encode({ at: now, by: 999999999 }));
    assert.equal((await read()).json.opening, false, "a gone opener cannot hold the app opening");
    write(opening, encode({ at: now, by: process.pid }));
    assert.deepEqual((await read()).json, { ...empty, bundle, desktop, updating: true, opening: true, failed: { at: now, message: "fixture opening failed" } });
    const old = new Date(now - 6 * 60_000);
    fs.utimesSync(updating, old, old);
    write(failed, encode({ at: old.getTime(), message: "old failure" }));
    write(opening, encode({ at: old.getTime(), by: process.pid }));
    assert.deepEqual((await read()).json, { ...empty, bundle, desktop });
    assert.equal((await register({ tools, host })).json.open, true);
    assert.equal(fs.existsSync(failed), false);
    assert.equal(fs.existsSync(updating), false);
    assert.deepEqual((await register({ tools: null }, mac)).json, { ...empty, bundle, desktop });
    assert.equal(readJSON(record).host, null);
    await child.stop();
    child = start();
    resident = await child.ready();
    assert.deepEqual((await read()).json, { ...empty, bundle, desktop });
    assert.equal((await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here).appCheck, installed);
    let cleared, clearing;
    if (!binary.typescript) {
      cleared = await openLine(resident, "", "kuvo/computers/events");
      t.after(() => cleared.close());
      clearing = cleared.frames();
      assert.equal((await clearing.next()).value.computers.find(row => row.here).appCheck, installed);
    }
    assert.equal((await register({ desktop, version: installed })).status, 200);
    local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
    assert.equal(local.appCheck, undefined);
    if (clearing) {
      let changed;
      do { changed = await clearing.next(); assert.equal(changed.done, false); }
      while (changed.value.computers.find(row => row.here).appCheck !== undefined);
      cleared.close();
    }
    const veryNew = "99999999999999999999999.0.0";
    assert.equal((await register({ desktop, version: veryNew })).status, 200);
    assert.equal(readJSON(record).desktopVersion, veryNew);
    local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
    assert.equal(local.appCheck, undefined);
    assert.equal((await register({ desktop, version: "not a version" })).status, 200);
    assert.equal(readJSON(record).desktopVersion, undefined);
  } finally { await child.stop(); }
});

test("the registered app host is proved before browser sign-in facts are read", async t => {
  if (process.platform !== "darwin") return t.skip("The Mac app's local host.");
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("App host registration");
  write(path.join(here.home, "box/kind"), "mac\n");
  const id = "fixture-site";
  write(path.join(here.home, "bin/integrations.json"), encode({ integrations: [{
    id, title: "Fixture site", summary: "A local test", kind: "Code and Work", symbol: "fixture",
    site: "https://example.invalid", how: "Browser", way: "browser",
  }] }));
  const password = "fixture-app-host-password";
  let proves = false, challenges = 0, reads = 0;
  const host = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const said = JSON.parse(Buffer.concat(chunks).toString("utf8") || "{}");
    res.setHeader("content-type", "application/json");
    res.setHeader("x-kuvo-host-version", "1");
    if (req.url === "/hello") {
      challenges++;
      const proof = proves ? createHmac("sha256", password).update(`kuvo-host-hello\0${said.nonce}\0${host.address().address}:${host.address().port}`).digest("hex") : "0".repeat(64);
      return res.end(encode({ proof }));
    }
    if (req.url === "/sites/signed-in" && req.headers.authorization === `Bearer ${password}`) {
      reads++;
      return res.end(encode({ sites: { [id]: true } }));
    }
    res.writeHead(403).end();
  });
  host.listen(0, "127.0.0.1");
  await once(host, "listening");
  t.after(() => { host.close(); host.closeAllConnections(); });
  const child = startBox({ binary, home: here.home, relay, env: here.env, mac: true });
  try {
    const resident = await child.ready();
    const app = { "x-kuvo-from": "app" };
    const tools = { url: `http://127.0.0.1:${host.address().port}/tools`, token: "fixture-browser-tools-token" };
    const register = body => request(resident, "POST", "kuvo/box/app", body, app);
    assert.equal((await register({ tools, host: { url: `http://127.0.0.1:${host.address().port}`, password } })).status, 200);
    const site = async () => {
      const answer = await request(resident, "GET", "kuvo/integrations");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.integrations.find(entry => entry.id === id);
    };
    assert.equal((await site()).siteSignedIn, undefined);
    assert.equal(reads, 0, "an unproved host must not receive the site request");
    assert.ok(challenges > 0);
    proves = true;
    assert.equal((await site()).siteSignedIn, true);
    assert.equal(reads, 1);
    assert.equal((await register({ desktop: path.join(here.env.HOME, "Kuvo.app") })).status, 200);
    assert.equal((await site()).siteSignedIn, true, "desktop registration preserves the app's host");
    assert.equal(reads, 2);
    assert.equal((await register({ tools })).status, 200);
    assert.equal((await site()).siteSignedIn, undefined);
    assert.equal(reads, 2, "a new browser registration must not send to the old host");
  } finally { await child.stop(); }
});

for (const mac of [false, true]) test(mac ? "the Mac announces its app and installed Kuvo version but keeps appCheck local" : "a machine announces its installed version even without a release feed worker", async t => {
  const binary = boxBinary();
  if (binary.typescript || mac && process.platform !== "darwin") return t.skip("A native resident's signed peer announcement.");
  const { computer, relay } = await bench(t);
  const here = await computer("Version announcement");
  const { main } = seedPeerSetup(here.home, relay.url);
  const installed = "0.8.0", app = "0.7.2";
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  if (mac) {
    write(path.join(here.home, "box/kind"), "mac\n");
    write(path.join(here.home, "run/mac-link.json"), encode({ phones: true, relay: relay.url, app }));
    write(path.join(here.home, "run/app.json"), encode({ desktop: path.join(here.env.HOME, "Kuvo.app"), desktopVersion: "0.8.0-beta.2", tools: null, host: null, at: Date.now() }));
  }
  const peer = await releaseMailPeer(t, relay, main, 2);
  const resident = await here.start().ready();
  const local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
  assert.deepEqual([local.version, local.kuvo, local.appCheck], [mac ? app : installed, installed, mac ? installed : undefined]);
  await peer.ready();
  const facts = await peer.receiveComputer(facts => facts.kuvo === installed && facts.version === (mac ? app : installed));
  assert.equal(facts.appCheck, undefined);
});

test("a legacy bridge recipient gets only the signed bridge facts, not the selected Rust version", async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("A native resident's transition announcement.");
  const { computer, relay } = await bench(t);
  const here = await computer("Bridge version announcement");
  const { main } = seedPeerSetup(here.home, relay.url);
  const { body, key } = box(t);
  const feed = createServer((_req, res) => res.writeHead(404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const bridgeVersion = "0.8.0-beta.49", bridgeBytes = Buffer.from("fixture bridge pack");
  const bridgePack = { url: `${url}/bridge.tar.gz`, sha256: digest(bridgeBytes) };
  const pack = { url: `${url}/rust.tar.gz`, sha256: digest("fixture Rust pack") };
  const bridge = encode(envelope({ ...body, version: bridgeVersion, pack: bridgePack }, key)).toString();
  const signed = encode(envelope({ ...body, pack, bridge, launch: "rust", packs: { [target]: pack } }, key));
  const selected = `versions/${body.version}-${pack.sha256.slice(0,12)}`;
  write(path.join(here.home, "active-release"), selected + "/bin");
  write(path.join(here.home, selected, "boxes.json"), signed);
  write(path.join(here.home, "updates/bridge/boxes.json"), bridge);
  write(path.join(here.home, "updates/bridge/pack"), bridgeBytes);
  const peer = await releaseMailPeer(t, relay, main, 2);
  await here.start(binary, { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key }).ready();
  await peer.ready();
  peer.announce({ kuvo: "0.8.0-beta.48" });
  const offered = await peer.receiveComputer(facts => facts.kuvo === bridgeVersion);
  assert.equal(offered.runningManifest, bridge);
  assert.equal(offered.installedSha256, bridgePack.sha256);
  assert.equal(offered.version, undefined, "the special bridge announcement must not carry a fallback Rust version");
  peer.announce({ kuvo: bridgeVersion, releaseTarget: target });
  const current = await peer.receiveComputer(facts => facts.kuvo === body.version && facts.version === body.version);
  assert.equal(current.releaseTarget, target);
});

test("the computers list counts a computer on the chosen release only once it runs that build", { timeout: 45000 }, async t => {
  const binary = boxBinary();
  // (The frozen TypeScript box judges by version name: a computer on the compatibility step,
  // which names the release's version, shows up to date there.)
  if (binary.typescript) return t.skip("The Rust fleet worker judges each computer by the build it runs.");
  const { computer, relay } = await bench(t);
  const here = await computer("Main");
  const { main } = seedPeerSetup(here.home, relay.url);
  const { body, key } = box(t);
  const feed = createServer((_req, res) => res.writeHead(404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const other = target === "x86_64-unknown-linux-musl" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-musl";
  const compatibility = { url: `${url}/box.tar.gz`, sha256: digest("fixture compatibility pack") };
  const packs = {
    [target]: { url: `${url}/here.tar.gz`, sha256: digest("this computer's Rust pack") },
    [other]: { url: `${url}/other.tar.gz`, sha256: digest("the other computer's Rust pack") },
  };
  const signed = encode(envelope({ ...body, pack: compatibility, launch: "rust", packs }, key));
  const selected = `versions/${body.version}-${packs[target].sha256.slice(0, 12)}`;
  write(path.join(here.home, "active-release"), selected + "/bin");
  write(path.join(here.home, selected, "boxes.json"), signed);
  const peer = await releaseMailPeer(t, relay, main, 2);
  const resident = await here.start(binary, { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key }).ready();
  await peer.ready();
  let seen;
  const listed = state => until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = seen = answer.json?.computers?.find(computer => !computer.here)?.fleetUpdate;
    return row?.state === state && row.current === body.version && { row, summary: answer.json.fleetUpdate, setupUpdate: answer.json.setupUpdate };
  }, `the other computer must be listed ${state}`).catch(error => {
    throw new Error(`${error.message}; it was listed ${JSON.stringify(seen)}`);
  });

  // The TypeScript box on the compatibility step: the release's version, not its build.
  peer.announce({ kuvo: body.version, installedSha256: compatibility.sha256 });
  const { row: stepping, summary: switching, setupUpdate: setupSwitching } = await listed("getting-ready");
  assert.equal(setupSwitching.state, "updating");
  assert.equal(setupSwitching.behind.length, 1);
  assert.equal(stepping.currentSha256, compatibility.sha256);
  assert.deepEqual([switching.phase, switching.done, switching.title, switching.detail],
    ["switching", 1, `Switching to ${body.version} · 1 of 2 done`, "1 still to switch."]);

  // Another build under the same version is not the chosen one either.
  peer.announce({ kuvo: body.version, releaseTarget: other, installedSha256: digest("another build") });
  await until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.find(computer => !computer.here)?.fleetUpdate;
    return row?.currentSha256 === digest("another build") && row;
  }, "the other computer's build must be listed").then(row => assert.notEqual(row.state, "up-to-date"));

  peer.announce({ kuvo: body.version, releaseTarget: other, installedSha256: packs[other].sha256 });
  const { summary: done, setupUpdate: setupDone } = await listed("up-to-date");
  assert.equal(setupDone.state, "up-to-date");
  assert.deepEqual(setupDone.behind, []);
  assert.deepEqual([done.phase, done.done, done.title], ["done", 2, `All 2 on ${body.version}`]);
});

test("a Mac app-owned home refuses the own-home app registration", async t => {
  if (process.platform !== "darwin") return t.skip("A Mac app-owned folder.");
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("App-owned home");
  write(path.join(here.home, "box/kind"), "mac\n");
  const env = { ...here.env, KUVO_BOX: "mac", KUVO_ENGINE_CONFIG: path.join(here.env.HOME, "config"),
    OPENCODE_PASSWORD: "conformance-local", KUVO_TEST_NO_PEERS: "1" };
  // The predecessor's app-owned server is foreground, not its installed resident.
  const child = binary.typescript ? boxCommand(binary, here.home, env, relay, ["serve"], {}, "pipe") :
    startBox({ binary, home: here.home, relay, env, mac: true });
  let output = "";
  if (binary.typescript) child.child.stdout.on("data", chunk => { output += chunk; });
  try {
    const resident = binary.typescript ? await until(() => {
      if (child.child.exitCode !== null) throw new Error(child.log());
      if (!output.includes("\n")) return;
      const { url } = JSON.parse(output.split("\n")[0]);
      return { port: Number(new URL(url).port), password: env.OPENCODE_PASSWORD };
    }, () => child.log()) : await child.ready();
    for (const method of ["GET", "POST"]) {
      const answer = await request(resident, method, "kuvo/box/app", method === "POST" ? { desktop: path.join(here.env.HOME, "Kuvo.app") } : undefined, { "x-kuvo-from": "app" });
      assert.equal(answer.status, 409, answer.text);
      assert.deepEqual(answer.json, { message: "Only Kuvo on a Mac in its own folder has its app register with it." });
    }
    const menu = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(menu.status, 200, menu.text);
    assert.equal(menu.json.applies, false);
    const stop = await request(resident, "POST", "kuvo/box/stop", {});
    assert.equal(stop.status, 409, stop.text);
  } finally { await child.stop(); }
});

test("the update status reports the installed release and a keeper's failed trial", async t => {
  const { computer } = await bench(t);
  const here = await computer("update-status", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  write(path.join(here.home, "bin/box-version"), "0.8.0-beta.1\n");
  write(path.join(here.home, "run/update-cannot"), "1740000000 0.8.0 123456789abc\n");
  write(path.join(here.home, "run/update.json"), '{"formatVersion":1,"latest":"0.8.0"}\n');
  const ready = await here.start().ready();
  const answer = await request(ready, "GET", "kuvo/update");
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json, {
    setUp: true, version: "0.8.0-beta.1", engine: here.engine.record.version, latest: "0.8.0",
    last: {
      at: 1740000000000, result: "failed", to: "0.8.0", message: "0.8.0 didn't start here",
    },
    updating: null, blocked: "Only a machine's own Kuvo Code folder updates itself.",
  });
  const refused = await request(ready, "POST", "kuvo/update", { now: true });
  assert.equal(refused.status, 409, refused.text);
  assert.deepEqual(refused.json, { message: answer.json.blocked });
  const engineLast = { at: 1740000001000, result: "back", from: "2.2.5", to: "2.2.6", message: "The new engine didn't start." };
  write(path.join(here.home, "run/update.json"), encode({ formatVersion: 1, latest: "0.8.0", engine: engineLast }));
  assert.deepEqual((await request(ready, "GET", "kuvo/update")).json, { ...answer.json, engineLast });
});

test("a member asks its main to check the release feed now or when it returns", async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform === "win32") return t.skip("This uses the Rust resident in a disposable Unix account.");
  // With no lease poll to send incidental mail, the actual relay's departure push
  // is the source of timely reach changes.
  const { computer, relay, leases } = await bench(t, { presenceEvents: true });
  const [main, member] = await Promise.all([computer("Main"), computer("Member")]);
  const old = main.start();
  let mainKey, mainAddress;
  try {
    const ready = await old.ready();
    const setup = await request(ready, "GET", "kuvo/setup");
    mainKey = setup.json.you.key;
    const identity = readJSON(path.join(main.home, "run/link.json"));
    mainAddress = relayAddress(Buffer.from(identity.secret, "base64url"));
    const invite = await request(ready, "POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.json.setup), "the main must hold a lease");
    assert.equal((await member.join(invite.json.code)).code, 0);
  } finally {
    await old.stop();
  }

  const key = keypair();
  let checked = 0;
  const feed = createServer((req, res) => {
    // Members also check the feed independently to offer releases their main
    // hasn't seen. Only the main's feed requests prove Update Now reached it.
    if (req.url === "/main/boxes.json") checked += 1;
    res.end(encode(envelope({ kuvo: "box/1", version: "0.8.0", engine: "2.2.6", spreads: true,
      pack: { url: "https://example.invalid/current.tar.gz", sha256: digest("current") } }, key)));
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const start = peer => {
    const home = path.join(peer.env.HOME, ".kuvo-code");
    if (!fs.existsSync(home)) {
      fs.renameSync(peer.home, home);
      write(path.join(home, "bin/box-version"), "0.8.0\n");
    }
    return startBox({ binary, home, relay, env: { ...peer.env,
      KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/${peer === main ? "main" : "member"}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key,
    } });
  };
  const primary = start(main);
  let other;
  try {
    other = start(member);
    const [first, second] = await Promise.all([primary.ready(), other.ready()]);
    await until(async () => (await request(first, "GET", "kuvo/update")).json.latest === "0.8.0", "the first check must finish");
    assert.equal(checked, 1);
    const asked = await request(second, "POST", "kuvo/update", { now: true });
    assert.equal(asked.status, 202, asked.text);
    assert.match(asked.json.message, /is checking for updates\.$/);
    await until(async () => checked === 2 && (await request(first, "GET", "kuvo/update")).json.updating === null,
      "the main must complete the check upon the member's authenticated request");

    const run = path.join(member.env.HOME, ".kuvo-code/run");
    const carrier = path.join(run, "fleet-check.json");
    const reach = path.join(run, "peer-reach.json");
    const memberLink = readJSON(path.join(run, "link.json"));
    const memberAddress = relayAddress(Buffer.from(memberLink.secret, "base64url"));
    const resume = relay.pause(mainAddress, memberAddress);
    // The pause prevents new traffic but cannot recall messages already on the socket.
    // Append one authenticated fixture announcement, and wait until the member has
    // filed it. Its actor processes the previous mail before this precise marker.
    const codec = await referenceMailCodec(t);
    const announcements = path.join(run, "peer-agents.json");
    const previous = await until(() => fs.existsSync(announcements) && readJSON(announcements)[mainKey], "the member must have the main's announcement");
    const at = Math.max(Date.now(), previous.at + 1);
    const mainLink = readJSON(path.join(main.env.HOME, ".kuvo-code/run/link.json"));
    const marker = codec.frame(codec.Frame.mail, 0, codec.sealOneWay(encode({ at, agents: { ...previous, at } }),
      Buffer.from(mainLink.key, "base64url"), Buffer.from((await request(second, "GET", "kuvo/setup")).json.you.key, "base64url")).message);
    relay.replay({ from: mainAddress, to: memberAddress, payload: marker });
    await until(() => readJSON(announcements)[mainKey]?.at === at, "the member must file the ordered relay marker");
    const beforeReach = fs.existsSync(reach) ? readJSON(reach) : {};
    try {
      // Preserve the interval after the peer receiver writes the observation
      // and before its new in-memory view is available to the updater.
      write(reach, encode({ ...beforeReach, [mainKey]: Date.now() }));
      const pending = await request(second, "POST", "kuvo/update", { now: true });
      assert.equal(pending.status, 202, pending.text);
      assert.match(pending.json.message, /checks for updates when .+ is back\.$/);
      assert.equal(typeof readJSON(carrier).at, "number");
    } finally {
      fs.rmSync(carrier, { force: true });
      write(reach, encode(beforeReach));
      resume();
    }
    const reconnect = relay.disconnect(mainAddress);
    try {
      await until(() => fs.existsSync(reach) && readJSON(reach)[mainKey], "the member must detect that its main is away");
      const pending = await request(second, "POST", "kuvo/update", { now: true });
      assert.equal(pending.status, 202, pending.text);
      assert.match(pending.json.message, /checks for updates when .+ is back\.$/);
      assert.equal(typeof readJSON(carrier).at, "number");
      assert.equal(checked, 2);
      await other.stop();
      other = start(member);
      await other.ready();
      assert.equal(typeof readJSON(carrier).at, "number");
    } finally {
      reconnect();
    }
    await until(() => checked === 3 && !fs.existsSync(carrier),
      () => `the kept request must reach the main after it reconnects (checks ${checked}, pending ${fs.existsSync(carrier)}, reach ${fs.existsSync(reach) ? fs.readFileSync(reach, "utf8") : "unrecorded"})\n${primary.log()}\n${other.log()}`);
  } finally {
    await other?.stop();
    await primary.stop();
  }
});

test("a discarded release signature does not stop the next signed feed check", async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform === "win32") return t.skip("This uses a Rust resident in a disposable Unix account.");
  const { computer } = await bench(t);
  const here = await computer("Standalone");
  const key = keypair();
  const signed = (version, signer) => envelope({
    kuvo: "box/1", version, engine: "2.2.6", spreads: true,
    pack: { url: "https://example.invalid/current.tar.gz", sha256: digest("current") },
  }, signer);
  write(path.join(here.home, "bin/box-version"), "0.8.0\n");
  write(path.join(here.home, "updates/release/boxes.json"), encode(signed("0.9.0", keypair())));
  const feed = createServer((_req, res) => res.end(encode(signed("0.8.0", key))));
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const child = here.start(binary, {
    KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key,
  });
  const resident = await child.ready();
  const update = () => request(resident, "GET", "kuvo/update");
  await until(async () => (await update()).json?.latest === "0.8.0", () => `the valid feed should still be checked\n${child.log()}`);
  assert.equal((await update()).json.version, "0.8.0");
  assert.equal(fs.existsSync(path.join(here.home, "run/fleet-ready.json")), false);
});

async function fixtureReleaseFeed(t, packBytes, { holdPack = false, engines = {}, engineVersion = "2.2.6" } = {}) {
  const key = keypair();
  const version = "0.8.0";
  const hash = digest(packBytes ?? "signed target");
  let downloads = 0;
  let signed;
  const waiting = [];
  const feed = createServer((req, res) => {
    if (req.url !== "/boxes.json") {
      downloads += 1;
      if (holdPack) { waiting.push(res); return; }
      return packBytes ? res.end(packBytes) : res.writeHead(404).end();
    }
    res.end(signed);
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const pack = { url: `http://127.0.0.1:${feed.address().port}/target.tar.gz`, sha256: hash };
  signed = encode(envelope({ kuvo: "box/1", version, engine: engineVersion, spreads: true,
    launch: "rust", pack, packs: { [target]: pack }, ...engines }, key));
  const updateEnv = {
    KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`,
    KUVO_TEST_RELEASE_KEY: key.key,
  };
  return { version, hash, signed, updateEnv, downloaded: () => downloads,
    releasePack() { holdPack = false; for (const response of waiting.splice(0)) if (!response.destroyed) response.end(packBytes); },
  };
}


test("the live update status reports checks, downloading and their actual saved outcomes", { timeout: 90000 }, async t => {
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("Live update status");
  // Keep the TS resident blocked from its real automatic feed; its actual
  // standalone updater has the existing test-key/local-URL seam.
  const home = binary.typescript ? here.home : path.join(here.env.HOME, ".kuvo-code");
  if (!binary.typescript) fs.renameSync(here.home, home);
  const version = "0.8.0-beta.1", fresh = "0.8.0", older = "0.7.2", engine = here.engine.record.version;
  write(path.join(home, "bin/box-version"), version + "\n");
  const key = keypair();
  const checks = [], packs = [];
  const feed = createServer((req, res) => (req.url === "/boxes.json" ? checks : packs).push(res));
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/pack.tar.gz`, sha256: digest("expected native pack") };
  const body = { kuvo: "box/1", version: fresh, engine, spreads: true, launch: "rust", pack, packs: { [target]: pack }, released: new Date().toISOString() };
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_RELEASE_AGE: "1" };
  const start = () => startBox({ binary, home, relay, env });
  const state = path.join(home, "run/update.json");
  let child = start(), updater;
  try {
    let resident = await child.ready();
    const status = async () => (await request(resident, "GET", "kuvo/update")).json;
    const sendNow = async () => request(resident, "POST", "kuvo/update", { now: true });
    const begin = async manual => {
      if (binary.typescript) {
        if (updater) assert.equal((await updater.exited).code, 0, updater.log());
        updater = launch(typescriptRuntime(), [`--config=${os.devNull}`, "--no-env-file", binary.file, "update", "--key", key.key, "--url", `${url}/boxes.json`, ...(manual ? ["--now"] : ["--round", "fixture-round"])], { ...env, BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" }, home);
      } else if (manual) {
        const answer = await sendNow();
        assert.equal(answer.status, 202, answer.text);
        assert.equal(answer.json.updating, "checking");
      }
    };
    const waitStatus = (predicate, why) => until(async () => {
      const current = await status();
      return predicate(current) && current;
    }, why, 12000);
    const expectedBase = { setUp: true, version, engine, latest: null, last: null, updating: "checking", blocked: binary.typescript ? "Only a machine's own Kuvo Code folder updates itself." : null };
    await begin(false);
    await until(() => checks.length === 1, "the first automatic check is in flight");
    assert.deepEqual(await status(), expectedBase);
    if (!binary.typescript) {
      const busy = await sendNow();
      assert.equal(busy.status, 409, busy.text);
      assert.deepEqual(busy.json, { message: "It's updating already." });
    }
    const at = Date.now();
    checks[0].writeHead(404).end();
    const empty = await waitStatus(s => s.last?.result === "current" && s.updating === null, "404 is the current release, not a failure");
    assert.deepEqual(empty, { ...expectedBase, last: { at: empty.last.at, result: "current", version }, updating: null });
    assert.ok(empty.last.at >= at && empty.last.at <= Date.now());
    const round = readJSON(state).round;
    await begin(true);
    await until(() => checks.length === 2, "the manual check is in flight");
    checks[1].end(encode(envelope(body, keypair())));
    const refused = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "untrusted release has a saved failure");
    assert.deepEqual(refused.last, { at: refused.last.at, result: "failed", message: "It isn't signed with a key this machine trusts." });
    assert.equal(refused.latest, null);
    assert.equal(readJSON(state).round, round);
    await begin(true);
    await until(() => checks.length === 3, "the next manual check is in flight");
    checks[2].end(encode(envelope({ ...body, version: older }, key)));
    const current = await waitStatus(s => s.latest === older && s.last?.result === "current" && s.updating === null, "older signed release does not update");
    assert.deepEqual(current.last, { at: current.last.at, result: "current", version });
    await begin(true);
    await until(() => checks.length === 4, "fresh signed check is in flight");
    checks[3].end(encode(envelope(body, key)));
    await until(() => packs.length === 1, "pack response is held open");
    const downloading = await waitStatus(s => s.updating === "downloading", "actual pack download is underway");
    assert.equal(downloading.latest, fresh);
    if (!binary.typescript) assert.equal((await sendNow()).status, 409);
    packs[0].end("different bytes from the signed digest");
    const failed = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "damaged signed pack failure is settled");
    assert.deepEqual(failed.last, { at: failed.last.at, result: "failed", message: "The release's files aren't what it says." });
    assert.deepEqual(readJSON(state).last, failed.last);
    if (updater) assert.equal((await updater.exited).code, 0, updater.log());
    await child.stop();
    child = start();
    resident = await child.ready();
    assert.deepEqual(await status(), failed);
    assert.equal(checks.length, 4);
  } finally { await updater?.stop(); await child.stop(); }
});

test("unknown and stopped versions settle a blocked update without contacting the feed", { timeout: 35000 }, async t => {
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("Blocked update status");
  const home = binary.typescript ? here.home : path.join(here.env.HOME, ".kuvo-code");
  if (!binary.typescript) fs.renameSync(here.home, home);
  const key = keypair();
  let fetches = 0;
  const feed = createServer((_req, res) => { fetches++; res.writeHead(404).end(); });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}/boxes.json`;
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELEASE_FEED: url, KUVO_TEST_RELEASE_KEY: key.key };
  const child = startBox({ binary, home, relay, env });
  let updater;
  try {
    const resident = await child.ready();
    const begin = async manual => {
      if (binary.typescript) {
        if (updater) assert.equal((await updater.exited).code, 0, updater.log());
        updater = launch(typescriptRuntime(), [`--config=${os.devNull}`, "--no-env-file", binary.file, "update", "--key", key.key, "--url", url, ...(manual ? ["--now"] : ["--round", "fixture-round"])], { ...env, BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" }, home);
      } else if (manual) {
        const answer = await request(resident, "POST", "kuvo/update", { now: true });
        assert.equal(answer.status, 202, answer.text);
      }
    };
    const wait = message => until(async () => {
      const status = (await request(resident, "GET", "kuvo/update")).json;
      return status.last?.result === "blocked" && status.last.message === message && status.updating === null && status;
    }, message, 12000);
    await begin(false);
    const unknown = await wait("This computer’s box version is unknown.");
    assert.equal(unknown.version, null);
    assert.deepEqual(unknown.last, { at: unknown.last.at, result: "blocked", message: "This computer’s box version is unknown." });
    const state = path.join(home, "run/update.json");
    const round = readJSON(state).round;
    assert.equal(typeof round, "string");
    write(path.join(home, "bin/box-version"), "0.8.0-beta.1\n");
    write(path.join(home, "run/off"), "");
    await begin(true);
    const stopped = await wait("This computer’s box is stopped.");
    assert.equal(stopped.version, "0.8.0-beta.1");
    assert.deepEqual(stopped.last, { at: stopped.last.at, result: "blocked", message: "This computer’s box is stopped." });
    assert.equal(stopped.latest, null);
    assert.equal(readJSON(state).round, round);
    assert.equal(fetches, 0);
  } finally { await updater?.stop(); await child.stop(); }
});

test("a legacy trial that gave up reports its partial rollback once without changing kept data", async t => {
  const { computer } = await bench(t);
  const here = await computer("Legacy update outcome");
  const from = "0.8.0-beta.1", to = "0.8.0";
  write(path.join(here.home, "bin/box-version"), from + "\n");
  const resident = await here.start().ready();
  const state = path.join(here.home, "run/update.json"), lock = path.join(here.home, "run/.updating");
  const kept = path.join(here.home, "updates/rollback/files/kept");
  write(kept, "kept data");
  write(state, encode({ trial: { from, to, at: Date.now() }, running: "checking" }));
  fs.mkdirSync(lock);
  const ongoing = (await request(resident, "GET", "kuvo/update")).json;
  assert.equal(ongoing.updating, "checking");
  assert.equal(ongoing.last, null);
  assert.equal(readJSON(state).trial.to, to);
  fs.rmdirSync(lock);
  const finished = (await request(resident, "GET", "kuvo/update")).json;
  const message = `${to} didn't run well here, and not all of it could go back to ${from}: Kuvo updates again later. Your conversations stay as they are.`;
  assert.deepEqual(finished.last, { at: finished.last.at, result: "failed", message, from, to });
  assert.equal(finished.updating, null);
  assert.equal(readJSON(state).trial, undefined);
  assert.deepEqual(readJSON(state).last, finished.last);
  assert.deepEqual((await request(resident, "GET", "kuvo/update")).json, finished);
  const log = fs.readFileSync(path.join(here.home, "run/fleet-update.log"), "utf8").trim().split("\n").map(line => JSON.parse(line));
  assert.deepEqual(log, [{ at: finished.last.at, version: to, step: "rollback", message }]);
  assert.equal(fs.readFileSync(kept, "utf8"), "kept data");
});

test("only the local app can offer a release from a full folder path", async t => {
  const { computer } = await bench(t);
  const here = await computer("Local release offer");
  const resident = await here.start().ready();
  const denied = await request(resident, "POST", "kuvo/box/update", { from: "relative" });
  assert.equal(denied.status, 403, denied.text);
  assert.deepEqual(denied.json, { message: "Only Kuvo Code offers Kuvo on this computer a release." });
  for (const origin of ["app", "mac"]) {
    for (const body of [{ from: "relative" }, {}]) {
      const answer = await request(resident, "POST", "kuvo/box/update", body, { "x-kuvo-from": origin });
      assert.equal(answer.status, 400, answer.text);
      assert.deepEqual(answer.json, { message: "Send the full path to the release folder." });
    }
    const missing = await request(resident, "POST", "kuvo/box/update", { from: path.join(here.env.HOME, "no-release") }, { "x-kuvo-from": origin });
    assert.equal(missing.status, 422, missing.text);
    assert.deepEqual(missing.json, { message: "That release can't be read." });
  }
});

test("the local app's exact signed target offer survives restart and is used without downloading the pack", { timeout: releaseReturnMs + firstPreparationMs }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Rust target-specific local release media; the TS signed-offer reference uses receiveRelease.");
  const { computer, relay } = await bench(t);
  const here = await computer("App offered release");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const version = "0.8.0", previous = "0.8.0-beta.1", engineVersion = "2.2.6";
  const program = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  const key = keypair();
  const oldBytes = Buffer.from("installed signed pack");
  const oldHash = digest(oldBytes), old = `versions/${previous}-${oldHash.slice(0,12)}/bin`;
  const native = fs.readFileSync(binary.file);
  write(path.join(home, old, program), native, { mode: 0o700 });
  write(path.join(home, old, "box-version"), previous + "\n");
  write(path.join(home, path.dirname(old), "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine: engineVersion }));
  write(path.join(home, "active-release"), old);
  write(path.join(home, "run/engine.json"), encode({ ...here.engine.record, version: engineVersion }));
  const release = path.join(here.env.HOME, "release-material"), tree = path.join(release, "tree");
  const files = { [`bin/${program}`]: native, "bin/box-version": Buffer.from(version + "\n"), ...windowsRuntimeFiles(binary) };
  if (process.platform !== "win32") {
    for (const name of ["kuvo-start", "kuvo-setsid"]) files[`bin/${name}`] = fs.readFileSync(new URL(`../../box/resources/keeper/${name}`, import.meta.url));
  }
  for (const [file, bytes] of Object.entries(files)) write(path.join(tree, file), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(tree, "bin/opencode-plugins"));
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
    files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])) }));
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const system = process.platform === "win32" ? "windows" : process.platform;
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  let packRequests = 0;
  const feed = createServer((req, res) => {
    if (req.url !== "/boxes.json") packRequests++;
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const local = { url: `${url}/local.tar.gz`, sha256: digest(packBytes) };
  const foreignTarget = target === "x86_64-unknown-linux-musl" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-musl";
  const foreign = { url: `${url}/foreign.tar.gz`, sha256: digest("foreign target") };
  const base = { kuvo: "box/1", engine: engineVersion, spreads: true, launch: "rust" };
  const manifest = { ...base, version, pack: foreign, packs: { [target]: local, [foreignTarget]: foreign },
    [system]: { [arch]: engine.build } };
  const signed = encode(envelope(manifest, key));
  const oldPack = { url: `${url}/old.tar.gz`, sha256: oldHash };
  write(path.join(home, path.dirname(old), "boxes.json"), encode(envelope({ ...base, version: previous, pack: oldPack, packs: { [target]: oldPack } }, key)));
  write(path.join(home, path.dirname(old), "pack"), oldBytes);
  const media = path.join(here.env.HOME, "app-offer-media");
  const source = (name, body, signer = key) => {
    const folder = path.join(media, name);
    write(path.join(folder, "boxes.json"), encode(envelope(body, signer)));
    return folder;
  };
  const offer = source("valid", manifest);
  write(path.join(offer, "local.tar.gz"), packBytes);
  // Deliberately no foreign or legacy pack file: the local target is authoritative.
  const damaged = source("damaged", manifest);
  write(path.join(damaged, "local.tar.gz"), "changed bytes");
  const stranger = source("stranger", manifest, keypair());
  const privateRelease = source("private", { ...manifest, spreads: false });
  const missing = source("missing", manifest);
  const older = source("older", { ...manifest, version: "0.7.2" });
  const conflict = source("same-version-conflict", { ...manifest, version: previous });
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url,
    KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const start = () => startBox({ binary, home, relay, env });
  const keep = (...args) => {
    const done = spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
    assert.equal(done.status, 0, done.error?.message ?? done.stderr);
  };
  let child = start(), keeper;
  try {
    const resident = await child.ready();
    const share = from => request(resident, "POST", "kuvo/box/update", { from }, { "x-kuvo-from": "app" }, firstPreparationMs);
    const refused = await share(stranger);
    assert.equal(refused.status, 422, refused.text);
    assert.deepEqual(refused.json, { message: "It isn't signed with a key this machine trusts." });
    const restricted = await share(privateRelease);
    assert.equal(restricted.status, 422, restricted.text);
    assert.deepEqual(restricted.json, { message: "This release cannot be shared with your setup." });
    const unreadable = await share(missing);
    assert.equal(unreadable.status, 422, unreadable.text);
    assert.deepEqual(unreadable.json, { message: "That release can't be read." });
    const changed = await share(damaged);
    assert.equal(changed.status, 422, changed.text);
    assert.deepEqual(changed.json, { message: "The release's files aren't what it says." });
    for (const folder of [older, conflict]) {
      const ignored = await share(folder);
      assert.equal(ignored.status, 202, ignored.text);
      assert.equal(ignored.json.version, previous);
    }
    const accepted = await share(offer);
    assert.equal(accepted.status, 202, accepted.text);
    assert.equal(accepted.json.version, previous);
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), old);
    await child.stop();
    child = undefined;
    // The app's original media can disappear after its accepted handoff.
    fs.rmSync(media, { recursive: true, force: true });
    keeper = launch(binary.file, ["keep"], env, home);
    const selected = `versions/${version}-${local.sha256.slice(0,12)}/bin`;
    await until(() => fs.readFileSync(path.join(home, "active-release"), "utf8").trim() === selected && !fs.existsSync(path.join(home, "run/previous")),
      () => "the keeper did not confirm the signed local offer\n" + keeper.log(), releaseReturnMs);
    const retained = path.join(home, path.dirname(selected));
    assert.equal(digest(fs.readFileSync(path.join(retained, "pack"))), local.sha256);
    assert.deepEqual(readJSON(path.join(retained, "boxes.json")), JSON.parse(signed));
    assert.equal(packRequests, 0, "the accepted local bytes, not a pack URL, must be used");
    assert.equal((await request(readJSON(path.join(home, "run/serve.json")), "GET", "kuvo/update")).json.version, version);
  } finally {
    await child?.stop();
    if (keeper) {
      try { keep("off"); await until(() => keeper.child.exitCode !== null, () => keeper.log(), 15000); }
      finally { await keeper.stop(); }
    }
  }
});

test("a member shares its newer app offer while following the main's earlier signed choice", { timeout: releaseReturnMs }, async t => {
  const binary = boxBinary();
  if (binary.typescript || !fs.existsSync(releasedFixture("kuvo-link.js"))) return t.skip("Rust target-specific release media and reference relay codec.");
  const { computer, relay } = await bench(t);
  const here = await computer("Member with app media");
  const { main, member } = seedPeerSetup(here.home, relay.url, 2);
  const old = "0.8.0-beta.1", chosen = "0.8.0-beta.2", version = "0.8.0";
  const key = keypair();
  let downloads = 0;
  const feed = createServer((req, res) => {
    if (req.url !== "/boxes.json") downloads++;
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const bytes = Buffer.from("app's retained newer signed archive");
  const pack = { url: `${url}/app.tar.gz`, sha256: digest(bytes) };
  const priorBytes = Buffer.from("main chosen archive");
  const prior = { url: `${url}/chosen.tar.gz`, sha256: digest(priorBytes) };
  const base = { kuvo: "box/1", engine: "2.2.6", launch: "rust", spreads: true };
  const signed = encode(envelope({ ...base, version, pack, packs: { [target]: pack } }, key));
  const earlier = encode(envelope({ ...base, version: chosen, pack: prior, packs: { [target]: prior } }, key));
  const source = path.join(here.env.HOME, "app-offer");
  write(path.join(source, "boxes.json"), signed);
  write(path.join(source, "app.tar.gz"), bytes);
  const earlierSource = path.join(here.env.HOME, "earlier-app-media");
  write(path.join(earlierSource, "boxes.json"), earlier);
  write(path.join(earlierSource, "chosen.tar.gz"), priorBytes);
  write(path.join(here.home, "bin/box-version"), old + "\n");
  const options = { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  let child = here.start(binary, options);
  const peer = await releaseMailPeer(t, relay, member, 1);
  try {
    const resident = await child.ready();
    await peer.ready();
    peer.announce({ kuvo: old, releaseTarget: target });
    const share = from => request(resident, "POST", "kuvo/box/update", { from }, { "x-kuvo-from": "app" });
    const older = await share(earlierSource);
    assert.equal(older.status, 202, older.text);
    await peer.receiveComputer(facts => facts.candidate === chosen);
    peer.send({ want: chosen, sha256: prior.sha256 });
    const held = await peer.receive(value => value.version === chosen && (value.boxes || value.none));
    assert.equal(held.size, priorBytes.length);
    const olderFolder = path.join(here.home, "updates/app-offers", `${chosen}-${prior.sha256}`);
    const accepted = await share(source);
    assert.equal(accepted.status, 202, accepted.text);
    const first = await peer.receiveComputer(facts => facts.candidate === version);
    assert.equal(first.releaseManifest, signed.toString());
    assert.equal(first.staged, undefined, "the member does not choose its own offer");
    assert.equal(downloads, 0);
    assert.ok(fs.existsSync(olderFolder), "the active transfer protects superseded media");
    peer.send({ version: chosen, sha256: prior.sha256, part: 0 });
    const oldPart = await peer.receive(value => value.version === chosen && value.i === 0);
    assert.deepEqual(Buffer.from(oldPart.d, "base64"), priorBytes);
    peer.send({ want: version, sha256: pack.sha256 });
    const newHeader = await peer.receive(value => value.version === version && (value.boxes || value.none));
    assert.equal(newHeader.size, bytes.length);
    assert.equal((await share(source)).status, 202);
    assert.equal(fs.existsSync(olderFolder), false, "unleased superseded media is retired");
    peer.announce({ kuvo: old, releaseTarget: target, candidate: chosen, releaseManifest: earlier.toString() });
    const choice = path.join(here.home, "updates/release/boxes.json");
    await until(() => fs.existsSync(choice) && fs.readFileSync(choice, "utf8") === earlier.toString(), "the member follows its main's earlier offer");
    fs.rmSync(source, { recursive: true, force: true });
    fs.rmSync(earlierSource, { recursive: true, force: true });
    await child.stop();
    child = here.start(binary, options);
    await child.ready();
    await peer.ready();
    peer.announce({ kuvo: old, releaseTarget: target, candidate: chosen, releaseManifest: earlier.toString() });
    const after = await peer.receiveComputer(facts => facts.candidate === version);
    assert.equal(after.releaseManifest, signed.toString());
    peer.send({ want: version, sha256: pack.sha256 });
    const header = await peer.receive(value => value.version === version && (value.boxes || value.none));
    assert.equal(header.boxes, signed.toString());
    assert.equal(header.size, bytes.length);
    peer.send({ version, sha256: pack.sha256, part: 0 });
    const part = await peer.receive(value => value.version === version && value.i === 0);
    assert.deepEqual(Buffer.from(part.d, "base64"), bytes);
    assert.equal(fs.readFileSync(path.join(here.home, "bin/box-version"), "utf8").trim(), old);
  } finally { await child.stop(); }
});

test("a six-hour release round survives restart and Update Now admits a fresh release", { timeout: releaseReturnMs + firstPreparationMs }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("The TypeScript reference checks the six-hour round and immediate offer.");
  const { computer, relay } = await bench(t);
  const here = await computer("Scheduled update");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const key = keypair();
  const version = "0.8.0", previous = "0.8.0-beta.1", engineVersion = "2.2.6";
  const program = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  const old = `versions/${previous}-000000000000`;
  const native = fs.readFileSync(binary.file);
  write(path.join(home, old, "bin", program), native, { mode: 0o700 });
  write(path.join(home, old, "bin/box-version"), previous + "\n");
  write(path.join(home, old, "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine: engineVersion }));
  write(path.join(home, "active-release"), `${old}/bin`);
  write(path.join(home, "run/engine.json"), encode({ ...here.engine.record, version: engineVersion }));
  const release = path.join(here.env.HOME, "release");
  const tree = path.join(release, "tree");
  const files = { [`bin/${program}`]: native, "bin/box-version": Buffer.from(version + "\n"), ...windowsRuntimeFiles(binary) };
  if (process.platform !== "win32") {
    for (const name of ["kuvo-start", "kuvo-setsid"]) files[`bin/${name}`] = fs.readFileSync(new URL(`../../box/resources/keeper/${name}`, import.meta.url));
  }
  for (const [file, bytes] of Object.entries(files)) write(path.join(tree, file), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(tree, "bin/opencode-plugins"));
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
    files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])) }));
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const probeGate = path.join(release, "probe-go");
  const gatePath = `'${probeGate.replaceAll("'", "'\\''")}'`;
  const probeProgram = process.platform === "win32" ? undefined : Buffer.from(`#!/bin/sh
[ "$1" = --version ] || exit 1
while [ ! -e ${gatePath} ]; do sleep 0.05; done
`);
  const engine = await engineFeed(t, path.join(release, "engine"), probeProgram, { damageFirst: false, holdDownload: true });
  const system = process.platform === "win32" ? "windows" : process.platform;
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  let checks = 0, packs = 0, signed;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") { checks++; return res.end(signed); }
    if (req.url === "/fresh.tar.gz") { packs++; return res.end(packBytes); }
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/fresh.tar.gz`, sha256: digest(packBytes) };
  const older = { url: `${url}/old.tar.gz`, sha256: digest("the old signed pack") };
  const state = path.join(home, "run/update.json"), kept = path.join(home, "updates/release/boxes.json");
  const base = { kuvo: "box/1", engine: engineVersion, spreads: true, launch: "rust" };
  write(kept, encode(envelope({ ...base, version: previous, pack: older, packs: { [target]: older } }, key)));
  signed = encode(envelope({ ...base, version, released: new Date().toISOString(), pack, packs: { [target]: pack },
    [system]: { [arch]: engine.build } }, key));
  const roundSize = 6 * 3600_000;
  const offset = parseInt(digest(`${os.hostname()} ${home}`).slice(0, 8), 16) % roundSize;
  const round = () => String(Math.floor((Date.now() + offset) / roundSize));
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_RELEASE_AGE: "1", KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const start = () => startBox({ binary, home, relay, env });
  const keep = (...args) => {
    const done = spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
    assert.equal(done.status, 0, done.error?.message ?? done.stderr);
  };
  let child = start(), keeper;
  try {
    await child.ready();
    await until(() => fs.existsSync(state) && readJSON(state).latest === version,
      () => `the initial automatic check did not finish\n${child.log()}`);
    assert.equal(readJSON(state).round, round());
    const automatic = readJSON(state).last;
    assert.deepEqual(automatic, { at: automatic.at, result: "waiting", version, message: "Automatic checks wait a few days after publication." });
    assert.equal(checks, 1);
    assert.equal(packs, 0, "ordinary checks wait three days after publication");
    const checked = readJSON(state).checked;
    await child.stop();
    child = start();
    await child.ready();
    // The resident runs its fleet round immediately and every two seconds.
    await new Promise(resolve => setTimeout(resolve, 4000));
    assert.equal(checks, 1, "the same automatic round must not fetch after restart");
    assert.equal(readJSON(state).checked, checked);
    assert.equal(packs, 0);
    await child.stop();
    // A saved earlier round proves the elapsed-round branch without waiting six hours.
    write(state, encode({ ...readJSON(state), round: String(Number(round()) - 1) }));
    child = start();
    await child.ready();
    await until(() => checks === 2 && readJSON(state).round === round(), "the next elapsed round must check once");
    assert.equal(packs, 0);
    await child.stop();
    child = undefined;
    keeper = launch(binary.file, ["keep"], env, home);
    const serve = path.join(home, "run/serve.json");
    const resident = await until(async () => {
      try { const record = readJSON(serve); return (await request(record, "GET", "kuvo/info")).status === 200 && record; } catch { return false; }
    }, () => "the earlier resident did not answer\n" + keeper.log(), 25000);
    const manual = await request(resident, "POST", "kuvo/update", { now: true });
    assert.equal(manual.status, 202, manual.text);
    await until(() => checks === 3 && packs === 1 && fs.readFileSync(kept, "utf8") === signed.toString(),
      "the manual check must pick the fresh signed offer despite the earlier choice");
    // The compatibility engine URL is deliberately held forever: no new Rust release reads it.
    assert.equal(fs.existsSync(engine.calls), false);
    const selected = `versions/${version}-${pack.sha256.slice(0,12)}/bin`;
    await until(() => fs.readFileSync(path.join(home, "active-release"), "utf8").trim() === selected && !fs.existsSync(path.join(home, "run/previous")),
      () => "the keeper did not confirm the manual signed release\n" + keeper.log(), releaseReturnMs);
    const current = await request(readJSON(serve), "GET", "kuvo/update");
    assert.equal(current.json.version, version);
    assert.equal(fs.existsSync(engine.calls), false);
    assert.deepEqual(current.json.last, { at: current.json.last.at, result: "updated", from: previous, to: version });
    assert.equal(readJSON(state).round, round());
  } finally {
    await child?.stop();
    if (keeper) {
      try { keep("off"); await until(() => keeper.child.exitCode !== null, () => keeper.log(), 15000); }
      finally { await keeper.stop(); }
    }
  }
});

test("an empty release feed is checked only once in the saved automatic round", { timeout: 35000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the native automatic release worker.");
  const { computer } = await bench(t);
  const here = await computer("Empty feed");
  write(path.join(here.home, "bin/box-version"), "0.8.0-beta.1\n");
  const key = keypair();
  let checks = 0;
  const feed = createServer((_req, res) => { checks++; res.writeHead(404).end(); });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const env = { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const state = path.join(here.home, "run/update.json");
  let child = here.start(binary, env);
  await child.ready();
  const kept = await until(() => fs.existsSync(state) && readJSON(state).round, "a completed 404 check must save its round");
  assert.equal(checks, 1);
  await child.stop();
  child = here.start(binary, env);
  const resident = await child.ready();
  await new Promise(resolve => setTimeout(resolve, 4000));
  assert.equal(checks, 1);
  assert.equal(readJSON(state).round, kept);
  assert.equal((await request(resident, "GET", "kuvo/update")).json.latest, null);
});

test("a failed fleet download can be retried for the same signed target", { timeout: 30000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const here = await computer("Standalone", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const { version, hash, updateEnv, downloaded } = await fixtureReleaseFeed(t);
  const installed = "0.8.0-beta.1";
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  const child = here.start(binary, updateEnv);
  await child.ready();
  await until(() => downloaded() === 1, "the updater must try its signed target");
  const failed = path.join(here.home, "run/fleet-cannot.json");
  await until(() => fs.existsSync(failed), () => `the fleet failure must be available for retry\n${child.log()}`);
  assert.deepEqual([readJSON(failed).version, readJSON(failed).sha256, readJSON(failed).fixable], [version, hash, true]);
  await child.stop();
  const restarted = here.start(binary, updateEnv);
  const resident = await restarted.ready();
  const stale = await request(resident, "POST", "kuvo/update/retry", { target: version, targetSha256: digest("older offer") });
  assert.equal(stale.status, 409, stale.text);
  assert.equal(downloaded(), 1);
  const retry = await request(resident, "POST", "kuvo/update/retry", { target: version, targetSha256: hash });
  assert.equal(retry.status, 202, retry.text);
  assert.deepEqual([retry.json.target, retry.json.targetSha256, retry.json.state, retry.json.canRetry], [version, hash, "cannot", false]);
  await until(() => downloaded() === 2 && fs.existsSync(failed), "the updater must try the same signed target once more");
  assert.equal((await request(resident, "GET", "kuvo/update")).json.version, installed);
});

async function pairedUpdateComputers(t, { agents = false } = {}) {
  const { computer, leases, relay } = await bench(t, { agents });
  const make = name => computer(name, undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const [main, member] = await Promise.all([make("Main"), make("Member")]);
  const old = main.start();
  const previous = await old.ready();
  const setup = await request(previous, "GET", "kuvo/setup");
  const invite = await request(previous, "POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "the main must hold a lease");
  const joined = await member.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  await old.stop();
  return { main, member, relay };
}

async function runsOn(record) {
  const line = await openLine(record, "", "kuvo/setup/runs-on/events");
  try {
    assert.equal(line.status, 200);
    for await (const frame of line.frames()) return frame;
  } finally {
    line.close();
  }
  assert.fail("Runs on returned no snapshot");
}

test("the returning bridge stays out of work placement during its Rust trial", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust resident's trial announcement.");
  // (Their conversations are the coding agents', on the scripted Grok.)
  const { main, member, relay } = await pairedUpdateComputers(t, { agents: true });
  const { body, key } = box(t);
  const feed = createServer((_request, response) => response.writeHead(404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/rust.tar.gz`, sha256: digest("Rust pack") };
  const bridgePack = { url: `${url}/bridge.tar.gz`, sha256: digest("bridge pack") };
  const bridgeVersion = "0.8.0-beta.49";
  const bridge = encode(envelope({ ...body, version: bridgeVersion, pack: bridgePack }, key)).toString();
  const signed = encode(envelope({ ...body, pack, bridge, launch: "rust", packs: { [target]: pack } }, key));
  const selected = `versions/${body.version}-${pack.sha256.slice(0, 12)}`;
  const previous = `versions/${bridgeVersion}-${bridgePack.sha256.slice(0, 12)}`;
  const trial = path.join(member.home, "run/previous");
  for (const peer of [main, member]) {
    write(path.join(peer.home, "active-release"), selected + "/bin");
    write(path.join(peer.home, selected, "boxes.json"), signed);
  }
  write(path.join(member.home, previous, "boxes.json"), bridge);
  write(trial, previous + "/bin");
  const sender = "ses_confirmedWork", recipient = "ses_returningWork";
  const mainChild = "ses_childOfReturning", memberChild = "ses_childOfConfirmed";
  const mainToolChild = "ses_toolChildOfReturning", memberToolChild = "ses_toolChildOfConfirmed";
  for (const [computer, id, child, toolChild, lead] of [[main, sender, mainChild, mainToolChild, recipient], [member, recipient, memberChild, memberToolChild, sender]]) {
    const directory = path.join(computer.home, "chats");
    fs.mkdirSync(directory, { recursive: true });
    computer.agents.seed(id, { title: id, directory });
    for (const id of [child, toolChild]) computer.agents.seed(id, { title: id, directory, metadata: {
      kuvo: { startedBy: lead, line: [lead], wake: ["finished"], depth: 1 },
    } });
  }
  const updateEnv = { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const [observer, returning] = await Promise.all([main.start(binary, updateEnv).ready(), member.start(binary, updateEnv).ready()]);
  // The children are at work, so a stop that reaches one ends its turn.
  for (const [computer, children] of [[main, [mainChild, mainToolChild]], [member, [memberChild, memberToolChild]]]) {
    for (const child of children) await computer.agents.holdTurn(child);
  }
  const peerKey = (await request(returning, "GET", "kuvo/setup")).json.you.key;
  const announced = path.join(main.home, "run/peer-agents.json");
  const facts = () => fs.existsSync(announced) && readJSON(announced)[peerKey]?.computer;
  await until(() => {
    const said = facts();
    return said?.kuvo === bridgeVersion && said.releaseTarget === target &&
      said.installedSha256 === bridgePack.sha256 && said.switching?.sha256 === pack.sha256;
  }, "the Rust resident should announce its trial while the bridge remains current");
  const row = async () => (await runsOn(observer)).computers.find(item => item.computer.id === peerKey);
  const waiting = await until(async () => {
    const current = await row();
    return current?.away === true && current?.updating === true && current;
  }, "the returning computer should have a placement row held for its trial");
  assert.deepEqual([waiting.away, waiting.updating], [true, true]);
  const mainKey = (await request(observer, "GET", "kuvo/setup")).json.you.key;
  await until(() => {
    try { return readJSON(path.join(member.home, "run/peer-agents.json"))[mainKey]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "the returning resident should know the confirmed main");
  const codec = await referenceMailCodec(t);
  const mail = (from, to, peer, fields) => {
    const source = readJSON(path.join(from.home, "run/link.json"));
    const destination = readJSON(path.join(to.home, "run/link.json"));
    const secret = Buffer.from(source.key, "base64url"), key = Buffer.from(peer, "base64url");
    const payload = codec.frame(codec.Frame.mail, 0, codec.sealOneWay(encode({ at: Date.now(), ...fields }), secret, key).message);
    const packet = { from: relayAddress(Buffer.from(source.secret, "base64url")),
      to: relayAddress(Buffer.from(destination.secret, "base64url")), payload };
    relay.replay(packet);
    return { packet, secret, key };
  };
  const calls = [];
  for (const [from, to, lead, child, peer, callerKey] of [
    [main, member, sender, memberChild, peerKey, mainKey],
    [member, main, recipient, mainChild, mainKey, peerKey],
  ]) {
    write(path.join(to.home, "run/work/homes.json"), encode({ [lead]: { key: callerKey, at: Date.now() } }));
    const id = from === main ? "cal_trialStopWorkMain0001" : "cal_trialStopWorkMember0001";
    const file = path.join(from.home, "run/outbox/sending", id + ".json");
    const at = Date.now();
    const call = { tool: "stop_session", args: { session: child }, as: { name: "Lead", free: true, rules: [] } };
    const saved = { call, from: lead, to: "", peer, at, wait: false, quiet: true };
    write(file, encode(saved));
    // An already in-flight authenticated request must be ignored during the trial too.
    const inFlight = mail(from, to, peer, { call: { id, from: lead, made: at, at, ...call } });
    calls.push({ id, file, to, child, inFlight, result: path.join(to.home, "run/work/call-results", id + ".json") });
  }
  // A real caller, not a prebuilt outbox record, also keeps its work call through the trial.
  const requested = [];
  for (const [from, to, record, lead, child, peer] of [
    [main, member, observer, sender, memberToolChild, peerKey],
    [member, main, returning, recipient, mainToolChild, mainKey],
  ]) {
    const homes = path.join(from.home, "run/work/homes.json");
    const before = fs.existsSync(homes) ? readJSON(homes) : {};
    // The lead remembers the computer on which it previously started this child.
    write(homes, encode({ ...before, [child]: { key: peer, at: Date.now() } }));
    const answer = await request(record, "POST", "kuvo/agent-tools", { name: "stop_session", arguments: { session: child }, session: lead });
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.isError, false, answer.json.text);
    assert.match(answer.json.text, /kept/);
    const outbox = path.join(from.home, "run/outbox/sending");
    const saved = await until(() => fs.readdirSync(outbox).filter(name => name.startsWith("cal_")).map(name => path.join(outbox, name)).find(file => {
      try { return readJSON(file).call?.args?.session === child; } catch { return false; }
    }), "the actual tool should save its work call");
    assert.equal(readJSON(saved).sentTo, undefined);
    requested.push({ from, to, lead, child, saved });
  }
  const pending = [];
  for (const [computer, local, remote, here, there] of [
    [main, sender, recipient, mainKey, peerKey], [member, recipient, sender, peerKey, mainKey],
  ]) {
    const outbox = path.join(computer.home, "run/outbox/sending");
    const remoteFile = path.join(outbox, "ltr_trialWork.json");
    const controlFile = path.join(outbox, "ltr_localWork.json");
    const letter = (to, peer, words, at) => ({ to, peer, text: words, at, wait: false,
      note: { from: "Your computers", words, delivery: "queue" } });
    write(remoteFile, JSON.stringify(letter(remote, there, "Work after confirmation", Date.now() - 1000)));
    write(controlFile, JSON.stringify(letter(local, here, "Local work", Date.now())));
    await until(() => !fs.existsSync(controlFile), "the local letter should finish a real outbox round");
    assert.equal(readJSON(remoteFile).sentTo, undefined, "the remote letter should not have been attempted");
    pending.push(remoteFile);
  }
  for (const [resident, id, to] of [[observer, sender, peerKey], [returning, recipient, mainKey]]) {
    await until(async () => (await request(resident, "GET", `kuvo/agents/api/session/${id}`)).status === 200,
      "the saved conversation should be readable");
    const direct = await request(resident, "POST", "kuvo/moves", { kind: "chat", id, to, receipt: true });
    assert.equal(direct.status, 409, direct.text);
    const places = await request(resident, "GET", `kuvo/moves/places?kind=chat&id=${id}`);
    assert.equal(places.status, 200, places.text);
    assert.equal(places.json.places.find(place => place.key === to)?.ok, false);
  }

  // A work-row receipt is handled by the same resident actor as calls. Two receipts
  // per direction prove that it processed the in-flight call and ran another outbox
  // round after the saved calls were written, without opening the trial to work.
  for (const [from, to, peer] of [[main, member, peerKey], [member, main, mainKey]]) {
    for (const suffix of ["First", "Second"]) {
      const id = `rws_trialBarrier${suffix}`;
      const before = relay.delivered.length;
      const probe = mail(from, to, peer, { rows: { id, at: Date.now(), leads: {} } });
      await until(() => relay.delivered.slice(before).some(({ from, to, payload }) => {
        if (!from.equals(probe.packet.to) || !to.equals(probe.packet.from)) return false;
        const packet = codec.readFrame(payload);
        if (packet?.kind !== codec.Frame.mail) return false;
        const value = JSON.parse(codec.openOneWay(packet.body, probe.secret, probe.key).payload);
        return value.delivered?.id === id && value.delivered.ok === true;
      }), "the remote-work actor should acknowledge the row snapshot during the trial");
    }
  }
  for (const { saved, to, child } of requested) {
    assert.equal(readJSON(saved).sentTo, undefined);
    assert.equal(to.agents.cancels(child), 0);
  }
  for (const { file, to, child, result } of calls) {
    assert.equal(readJSON(file).sentTo, undefined, "the held call must not be marked sent");
    assert.equal(fs.existsSync(result), false, "an in-flight call must not be accepted on trial");
    assert.equal(to.agents.cancels(child), 0);
  }

  // The keeper owns confirmation. Publish its saved result and let the resident observe it.
  const confirmationStart = relay.delivered.length;
  fs.unlinkSync(trial);
  await until(() => facts()?.kuvo === body.version && !facts()?.switching, "the main should hear the confirmed Rust release");
  await until(async () => {
    const ready = await row();
    return ready && !ready.away && !ready.updating;
  }, "the confirmed Rust resident should be available for work");
  await until(() => pending.every(file => !fs.existsSync(file)), "both saved remote letters should settle after confirmation");
  for (const [computer, session] of [[main, sender], [member, recipient]]) {
    await until(() => computer.agents.prompts().some(text => text.includes("Work after confirmation")),
      "the remote work should arrive in the conversation");
    assert.equal(computer.agents.prompts().filter(text => text.includes("Work after confirmation")).length, 1);
  }
  // The returning computer must tell its peer that the trial is over before sending work.
  // The relay delivers these packets in order, but their resident actors run independently.
  const returningCall = calls.find(({ to }) => to === main);
  const mainSecret = Buffer.from(readJSON(path.join(main.home, "run/link.json")).key, "base64url");
  const memberPublic = codec.publicOf(returningCall.inFlight.secret);
  const fromReturning = () => relay.delivered.slice(confirmationStart).flatMap(({ from, to, payload }) => {
    if (!from.equals(returningCall.inFlight.packet.from) || !to.equals(returningCall.inFlight.packet.to)) return [];
    const packet = codec.readFrame(payload);
    if (packet?.kind !== codec.Frame.mail) return [];
    return [JSON.parse(codec.openOneWay(packet.body, mainSecret, memberPublic).payload)];
  });
  await until(() => fromReturning().some(value => value.call?.id === returningCall.id),
    "the returning resident should send its saved call after confirmation");
  const sent = fromReturning();
  const confirmed = sent.findIndex(value => value.agents?.computer?.kuvo === body.version && !value.agents.computer.switching);
  const firstCall = sent.findIndex(value => value.call);
  assert.ok(confirmed >= 0 && confirmed < firstCall, "confirmation must precede the first work call on the wire");
  await until(() => calls.every(({ result }) => fs.existsSync(result)),
    () => "the saved work calls should reach the actual resident adapter after confirmation: " + JSON.stringify(calls.map(({ id, file, result }) => ({
      id, completed: fs.existsSync(result), pending: fs.existsSync(file) ? readJSON(file) : null,
    }))), 20000);
  for (const { id, to, child, inFlight } of calls) {
    // The exact packet held on trial is valid, not just an unrecognized wire shape.
    const before = relay.delivered.length;
    relay.replay(inFlight.packet);
    await until(() => relay.delivered.slice(before).some(({ from, to, payload }) => {
      if (!from.equals(inFlight.packet.to) || !to.equals(inFlight.packet.from)) return false;
      const packet = codec.readFrame(payload);
      if (packet?.kind !== codec.Frame.mail) return false;
      const value = JSON.parse(codec.openOneWay(packet.body, inFlight.secret, inFlight.key).payload);
      return value.delivered?.id === id && value.delivered.ok === true;
    }), "the receiver should acknowledge a replay of the previously held call");
    await until(() => to.agents.cancels(child) > 0, "the real stop call must take effect after confirmation");
    assert.equal(to.agents.cancels(child), 1, "the real stop call must take effect once");
  }
  for (const { from, to, lead, child, saved } of requested) {
    await until(() => !fs.existsSync(saved), "the caller's real work call must settle", 20000);
    const heard = () => from.agents.prompts().filter(text => text.includes(`Stopped "${child}".`));
    await until(() => heard().length === 1, "the caller's lead should hear the actual result", 20000);
    assert.equal(to.agents.cancels(child), 1);
    const id = path.basename(saved, ".json");
    assert.ok(fs.existsSync(path.join(to.home, "run/work/call-results", id + ".json")));
    const source = readJSON(path.join(from.home, "run/link.json")), destination = readJSON(path.join(to.home, "run/link.json"));
    const sourceSecret = Buffer.from(source.key, "base64url"), destinationSecret = Buffer.from(destination.key, "base64url");
    const sourceAddress = relayAddress(Buffer.from(source.secret, "base64url")), destinationAddress = relayAddress(Buffer.from(destination.secret, "base64url"));
    const original = relay.delivered.find(({ from, to, payload }) => {
      if (!from.equals(sourceAddress) || !to.equals(destinationAddress)) return false;
      const packet = codec.readFrame(payload);
      return packet?.kind === codec.Frame.mail && JSON.parse(codec.openOneWay(packet.body, destinationSecret, codec.publicOf(sourceSecret)).payload).call?.id === id;
    });
    assert.ok(original, "the real caller's packet was delivered");
    const before = relay.delivered.length;
    relay.replay(original);
    await until(() => relay.delivered.slice(before).some(({ from, to, payload }) => {
      if (!from.equals(destinationAddress) || !to.equals(sourceAddress)) return false;
      const packet = codec.readFrame(payload);
      return packet?.kind === codec.Frame.mail && JSON.parse(codec.openOneWay(packet.body, sourceSecret, codec.publicOf(destinationSecret)).payload).delivered?.id === id;
    }), "a repeated actual call receives its saved receipt");
    assert.equal(to.agents.cancels(child), 1);
    assert.equal(heard().length, 1);
  }
  const direct = await request(observer, "POST", "kuvo/moves", { kind: "chat", id: sender, to: peerKey, receipt: true });
  assert.equal(direct.status, 202, direct.text);
});

test("the main can ask a reachable member to retry its failed fleet download", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { main, member } = await pairedUpdateComputers(t);

  const { version, hash, signed, updateEnv, downloaded } = await fixtureReleaseFeed(t);
  for (const peer of [main, member]) write(path.join(peer.home, "bin/box-version"), "0.8.0-beta.1\n");
  const [first, second] = await Promise.all([main.start(binary, updateEnv).ready(), member.start(binary, updateEnv).ready()]);
  const memberSetup = await request(second, "GET", "kuvo/setup");
  const key = memberSetup.json.you.key;
  const mainFailure = path.join(main.home, "run/fleet-cannot.json");
  const memberFailure = path.join(member.home, "run/fleet-cannot.json");
  await until(() => downloaded() === 2 && fs.existsSync(mainFailure) && fs.existsSync(memberFailure),
    "both computers must see the failed download");
  const announced = path.join(main.home, "run/peer-agents.json");
  const peerFailure = await until(() => fs.existsSync(announced) && readJSON(announced)[key]?.computer?.cannot,
    "the main must receive the member's failed target");
  assert.deepEqual([peerFailure.version, peerFailure.sha256, peerFailure.fixable], [version, hash, true]);
  const initial = file => fs.existsSync(file) && fs.statSync(file, { bigint: true }).ino;
  const oldMain = initial(mainFailure);
  const oldMember = initial(memberFailure);
  // The main already switched while the member's download was unavailable.
  const release = `versions/${version}-${hash.slice(0, 12)}`;
  write(path.join(main.home, release, "boxes.json"), signed);
  write(path.join(main.home, "active-release"), `${release}/bin`);
  const row = await until(async () => {
    const answer = await request(first, "GET", "kuvo/computers");
    const update = answer.json?.computers?.find(row => row.key === key)?.fleetUpdate;
    return answer.status === 200 && update?.state === "cannot" && update;
  }, "the member row must show the signed failure");
  assert.deepEqual(row, {
    current: "0.8.0-beta.1", target: version, targetSha256: hash, state: "cannot",
    reason: peerFailure.reason, fixable: true, canRetry: true,
    line: { words: `beta.1 · ${peerFailure.reason}`, tone: "warning", short: "Can’t update", brief: "Can’t update" },
  });
  const stale = await request(first, "POST", "kuvo/update/retry", { target: version, targetSha256: digest("older offer"), key });
  assert.equal(stale.status, 409, stale.text);
  const retry = await request(first, "POST", "kuvo/update/retry", { target: version, targetSha256: hash, key });
  assert.equal(retry.status, 202, retry.text);
  assert.deepEqual([retry.json.target, retry.json.targetSha256, retry.json.canRetry], [version, hash, false]);
  await until(() => downloaded() === 3 && initial(memberFailure) && initial(memberFailure) !== oldMember,
    "the member must try its signed target again");
  assert.equal(initial(mainFailure), oldMain);
});

test("the main can ask a member whose new release didn't start there to try it again", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { main, member } = await pairedUpdateComputers(t);
  const { version, hash, updateEnv, downloaded } = await fixtureReleaseFeed(t);
  for (const peer of [main, member]) write(path.join(peer.home, "bin/box-version"), "0.8.0-beta.1\n");
  // The member's keeper refused this release a minute ago: it didn't start there.
  const refusal = path.join(member.home, "run/update-cannot");
  write(refusal, `${Math.floor(Date.now() / 1000) - 60} ${version} ${hash.slice(0, 12)}\n`);
  const [first, second] = await Promise.all([main.start(binary, updateEnv).ready(), member.start(binary, updateEnv).ready()]);
  const key = (await request(second, "GET", "kuvo/setup")).json.you.key;
  const reason = `${version} didn't start here`;
  const row = await until(async () => {
    const answer = await request(first, "GET", "kuvo/computers");
    const update = answer.json?.computers?.find(row => row.key === key)?.fleetUpdate;
    return answer.status === 200 && update?.state === "cannot" && update.reason === reason && update;
  }, "the main must show the member's refused release, with Try Again");
  assert.deepEqual([row.target, row.targetSha256, row.fixable, row.canRetry, row.line],
    [version, hash, true, true, { words: `beta.1 · ${reason}`, tone: "warning", short: "Can’t update", brief: "Can’t update" }]);
  const before = downloaded();
  const retry = await request(first, "POST", "kuvo/update/retry", { target: version, targetSha256: hash, key });
  assert.equal(retry.status, 202, retry.text);
  await until(() => !fs.existsSync(refusal) && downloaded() > before,
    "the member must forget its refusal and try the release again");
});

// A computer that comes back on runs its release repair as it starts; a release it prepares in the
// same moment meets the repair's hold on the staging files. That's no failure: it waits, then goes on.
test("a release prepared while the staging files are held is tried again by itself, not left failed", {
  timeout: 90000, skip: boxBinary().typescript || process.platform === "win32" || !fs.existsSync("/usr/bin/python3"),
}, async t => {
  const binary = boxBinary();
  const { main, member } = await pairedUpdateComputers(t);
  const { updateEnv, downloaded } = await fixtureReleaseFeed(t, Buffer.from("a pack that can't be unpacked"));
  for (const peer of [main, member]) write(path.join(peer.home, "bin/box-version"), "0.8.0-beta.1\n");
  // (Held as a kernel lock by another process, as the keeper's repair holds it.)
  const lock = path.join(member.home, "run", ".release-staging.lock");
  fs.mkdirSync(path.dirname(lock), { recursive: true });
  const holder = spawn("/usr/bin/python3", ["-c", "import fcntl,sys; f=open(sys.argv[1],'a'); fcntl.flock(f, fcntl.LOCK_EX); print('held', flush=True); sys.stdin.read()", lock], { stdio: ["pipe", "pipe", "inherit"] });
  t.after(() => holder.kill());
  await once(holder.stdout, "data");
  await Promise.all([main.start(binary, updateEnv).ready(), member.start(binary, updateEnv).ready()]);
  const failure = path.join(member.home, "run", "fleet-cannot.json");
  await until(() => downloaded() >= 2, "both computers must fetch the release");
  // Give the member time to meet the held lock.
  await new Promise(resolve => setTimeout(resolve, 3000));
  const held = fs.existsSync(failure) ? readJSON(failure) : undefined;
  assert.notEqual(held?.reason, "operation would block", "a held lock must not be recorded as the release's failure");
  holder.stdin.end();
  await once(holder, "exit");
  // Let go, it prepares the release again by itself: this pack can't be unpacked, which it records.
  const after = await until(() => fs.existsSync(failure) && readJSON(failure), "the member must try the release again by itself", 30000);
  assert.notEqual(after.reason, "operation would block");
});

test("a member keeps its signed switching row during a quiet relay restart", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { main, member } = await pairedUpdateComputers(t);
  const { version, hash, signed, updateEnv } = await fixtureReleaseFeed(t);
  const installed = "0.8.0-beta.1";
  for (const computer of [main, member]) write(path.join(computer.home, "bin/box-version"), installed + "\n");
  const sender = member.start(binary, updateEnv);
  let observer = main.start(binary, updateEnv);
  const [first, second] = await Promise.all([observer.ready(), sender.ready()]);
  const key = (await request(second, "GET", "kuvo/setup")).json.you.key;
  const row = async resident => {
    const answer = await request(resident, "GET", "kuvo/computers");
    return answer.json?.computers?.find(row => row.key === key)?.fleetUpdate;
  };
  await until(async () => (await row(first))?.state === "cannot",
    "the main must receive the member's first preparation status");

  const release = `versions/${version}-${hash.slice(0, 12)}`;
  write(path.join(member.home, release, "boxes.json"), signed);
  write(path.join(member.home, "run/previous"), `versions/${installed}-000000000000/bin`);
  write(path.join(member.home, "active-release"), `${release}/bin`);
  const switching = async resident => until(async () => {
    const update = await row(resident);
    return update?.state === "updating" && update;
  }, "the member's row must report the signed switch on trial");
  const active = await switching(first);
  assert.deepEqual([active.current, active.target, active.targetSha256, active.stage, active.canRetry],
    [installed, version, hash, "switching", false]);
  assert.deepEqual(active.line, { words: `Switching to ${version}…`, tone: "working", phase: "switching", brief: "Switching…" });
  const retry = await request(first, "POST", "kuvo/update/retry", { key, target: version, targetSha256: hash });
  assert.equal(retry.status, 409, retry.text);
  const localRetry = await request(second, "POST", "kuvo/update/retry", { target: version, targetSha256: hash });
  assert.equal(localRetry.status, 409, localRetry.text);

  await sender.stop();
  const heardAt = async (age, { withoutComputer = false } = {}) => {
    await observer.stop();
    const peers = path.join(main.home, "run/peer-agents.json");
    const announced = readJSON(peers);
    const heard = Date.now() - age;
    announced[key].heard = heard;
    if (withoutComputer) delete announced[key].computer;
    write(peers, encode(announced));
    const reach = path.join(main.home, "run/peer-reach.json");
    write(reach, encode({ [key]: heard }));
    observer = main.start(binary, updateEnv);
    return { resident: await observer.ready(), heard };
  };
  const quiet = await heardAt(3 * 60_000);
  assert.deepEqual(await switching(quiet.resident), active);
  const offline = async (age, words, withoutComputer = false) => {
    const expired = await heardAt(age, { withoutComputer });
    const update = await until(async () => {
      const update = await row(expired.resident);
      return update?.state === "off" && update;
    }, `the quiet computer must say ${words}`);
    assert.equal(update.seen, expired.heard);
    assert.deepEqual(update.line, { words, tone: "off", phase: "off", brief: words });
    if (withoutComputer) assert.equal(update.current, null);
  };
  await offline(11 * 60_000 + 10_000, "beta.1 · seen 11 min ago");
  await offline(2 * 3_600_000 + 5 * 60_000, "beta.1 · seen 2h ago");
  await offline(26 * 3_600_000, "beta.1 · seen yesterday");
  await offline(3 * 86_400_000 + 60_000, "beta.1 · seen 3 days ago");
  await offline(5_000, "Seen just now", true);
});

test("an away member waits or shows its staged release switching", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { main, member } = await pairedUpdateComputers(t);
  const { version, hash, signed, updateEnv, downloaded } = await fixtureReleaseFeed(t, undefined, { holdPack: true });
  const installed = "0.8.0-beta.1";
  for (const computer of [main, member]) write(path.join(computer.home, "bin/box-version"), installed + "\n");
  let observer = main.start(binary, updateEnv);
  let sender = member.start(binary, updateEnv);
  const [first, second] = await Promise.all([observer.ready(), sender.ready()]);
  const key = (await request(second, "GET", "kuvo/setup")).json.you.key;
  const peers = path.join(main.home, "run/peer-agents.json");
  const reach = path.join(main.home, "run/peer-reach.json");
  const facts = () => fs.existsSync(peers) && readJSON(peers)[key]?.computer;
  const rowIn = (resident, state) => until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.find(computer => computer.key === key)?.fleetUpdate;
    return row?.state === state && row;
  }, `the member must report ${state}`);
  const quiet = async age => {
    await sender.stop();
    await observer.stop();
    const announced = readJSON(peers);
    const heard = Date.now() - age;
    announced[key].heard = heard;
    write(peers, encode(announced));
    write(reach, encode({ [key]: heard }));
    observer = main.start(binary, updateEnv);
    return observer.ready();
  };

  await until(() => downloaded() >= 2 && facts()?.kuvo === installed,
    "the main must have heard from its member while both pack downloads are held");
  // The event-driven worker may publish a preparing row before the peer has sent its
  // target. Compare settled signed facts rather than the intermediate no-digest row.
  const preparing = await until(async () => {
    const row = await rowIn(first, "getting-ready");
    return row.targetSha256 === hash && row;
  }, "the member's preparing row must name the signed target");
  const off = await rowIn(await quiet(5_000), "off");
  assert.deepEqual([off.current, off.target, off.targetSha256, off.line.phase],
    [preparing.current, preparing.target, preparing.targetSha256, "off"]);

  // Resume with the normal preparation receipt already written, before any trial.
  const release = path.join(member.home, `versions/${version}-${hash.slice(0, 12)}`);
  write(path.join(release, "box.json"), encode({ kuvo: "box/1", version, launch: "rust" }));
  write(path.join(release, "boxes.json"), signed);
  const program = path.join(release, "bin", process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box");
  fs.mkdirSync(path.dirname(program), { recursive: true });
  fs.copyFileSync(binary.file, program);
  write(path.join(member.home, "run/fleet-ready.json"), encode({ version, sha256: hash }));
  sender = member.start(binary, updateEnv);
  await sender.ready();
  const ready = await rowIn(await observer.ready(), "ready");
  assert.deepEqual([ready.current, ready.target, ready.targetSha256], [installed, version, hash]);
  assert.deepEqual(facts().staged, { version, sha256: hash });
  assert.equal(facts().switching, undefined);

  // The main is restarting, but the member's already prepared pack has not
  // disappeared. On a cold member restart, mark the main as away before the
  // fleet worker reads its kept choice; readiness must not go backwards.
  const mainKey = (await request(await observer.ready(), "GET", "kuvo/setup")).json.you.key;
  await sender.stop();
  await observer.stop();
  write(path.join(member.home, "run/peer-reach.json"), encode({ [mainKey]: Date.now() }));
  sender = member.start(binary, updateEnv);
  const waiting = await sender.ready();
  const stillReady = await until(async () => {
    const answer = await request(waiting, "GET", "kuvo/computers");
    const local = answer.json?.computers?.find(computer => computer.here)?.fleetUpdate;
    return local?.state === "ready" && local;
  }, "a prepared member must stay Ready while its main is restarting", 5000);
  assert.deepEqual(stillReady, ready);
  observer = main.start(binary, updateEnv);
  await observer.ready();

  const switching = await rowIn(await quiet(3 * 60_000), "updating");
  assert.deepEqual([switching.current, switching.target, switching.targetSha256, switching.stage, switching.canRetry],
    [installed, version, hash, "switching", false]);
  assert.deepEqual(switching.line, { words: `Switching to ${version}…`, tone: "working", phase: "switching", brief: "Switching…" });
});

test("the computers list shows a retryable failure for the signed fleet target", { timeout: 30000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const here = await computer("Standalone", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const { version, hash, updateEnv } = await fixtureReleaseFeed(t);
  const installed = "0.8.0-beta.1";
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  const resident = await here.start(binary, updateEnv).ready();
  const failed = path.join(here.home, "run/fleet-cannot.json");
  await until(() => fs.existsSync(failed), "the updater must record its failure");
  const { reason } = readJSON(failed);
  const { progress, setupUpdate, key } = await until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.find(row => row.here);
    return answer.status === 200 && row?.fleetUpdate?.state === "cannot" &&
      { progress: row.fleetUpdate, setupUpdate: answer.json.setupUpdate, key: row.key };
  }, "the computer row must include the retryable failure");
  assert.deepEqual(progress, {
    current: installed, target: version, targetSha256: hash, state: "cannot",
    reason, fixable: true, canRetry: true,
    line: { words: `beta.1 · ${reason}`, tone: "warning", short: "Can’t update", brief: "Can’t update" },
  });
  assert.equal(setupUpdate.state, "needs-attention");
  assert.deepEqual(setupUpdate.behindReasons, { [key]: reason });
});

test("an invalid signed pack offers Try Again, which downloads it again", { timeout: 30000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const here = await computer("Standalone", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const { version, hash, updateEnv, downloaded } = await fixtureReleaseFeed(t, Buffer.from("not a release archive"));
  const installed = "0.8.0-beta.1";
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  const starting = here.start(binary, updateEnv);
  const before = await starting.ready();
  const blocked = resident => until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.find(computer => computer.here)?.fleetUpdate;
    return row?.state === "cannot" && row;
  }, () => `the invalid signed pack must leave a blocked row after ${downloaded()} downloads`);
  const failure = await blocked(before);
  assert.deepEqual([failure.current, failure.target, failure.targetSha256, failure.fixable, failure.canRetry],
    [installed, version, hash, true, true]);
  assert.deepEqual(failure.line, { words: `beta.1 · ${failure.reason}`, tone: "warning", short: "Can’t update", brief: "Can’t update" });
  await starting.stop();
  const after = await here.start(binary, updateEnv).ready();
  assert.deepEqual(await blocked(after), failure);
  assert.equal(downloaded(), 1, "not again until it has waited");
  const retry = await request(after, "POST", "kuvo/update/retry", { target: version, targetSha256: hash });
  assert.equal(retry.status, 202, retry.text);
  await until(() => downloaded() === 2, "Try Again downloads the release again");
  assert.equal((await request(after, "GET", "kuvo/update")).json.version, installed);
});

test("a keeper refusal holds only its signed target, offers Try Again, and is tried again by itself once it has waited", { timeout: 45000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const here = await computer("Standalone", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const { version, hash, updateEnv, downloaded } = await fixtureReleaseFeed(t);
  const installed = "0.8.0-beta.1";
  const refusal = path.join(here.home, "run/update-cannot");
  // (Refused a minute ago: not due again by itself yet.)
  const time = Math.floor(Date.now() / 1000) - 60;
  const reason = `${version} didn't start here`;
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  write(refusal, `${time} ${version} ${hash.slice(0, 12)}\n`);
  const first = here.start(binary, updateEnv);
  const resident = await first.ready();
  const blocked = await until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.find(computer => computer.here)?.fleetUpdate;
    return row?.state === "cannot" && row;
  }, "the keeper's refusal must appear on the computer row");
  assert.deepEqual(blocked, {
    current: installed, target: version, targetSha256: hash, state: "cannot",
    reason, fixable: true, canRetry: true,
    line: { words: `beta.1 · ${reason}`, tone: "warning", short: "Can’t update", brief: "Can’t update" },
  });
  assert.deepEqual((await request(resident, "GET", "kuvo/update")).json.last,
    { at: time * 1000, result: "failed", to: version, message: reason });
  assert.equal(downloaded(), 0);
  // Try Again: the refusal goes, and the release is fetched again.
  assert.equal((await request(resident, "POST", "kuvo/update/retry", { target: version, targetSha256: hash })).status, 202);
  await until(() => downloaded() === 1, "Try Again must try the refused release again");
  assert.equal(fs.existsSync(refusal), false);
  await first.stop();

  // A refusal an hour and more old: tried again by itself.
  fs.rmSync(path.join(here.home, "run/fleet-cannot.json"), { force: true });
  write(refusal, `${time - 3600} ${version} ${hash.slice(0, 12)}\n`);
  const later = here.start(binary, updateEnv);
  await later.ready();
  await until(() => downloaded() === 2 && !fs.existsSync(refusal), "a refusal that has waited must be tried again");
  await later.stop();

  fs.rmSync(path.join(here.home, "run/fleet-cannot.json"), { force: true });
  write(refusal, `${time} ${version} ${digest("another signed pack").slice(0, 12)}\n`);
  const second = await here.start(binary, updateEnv).ready();
  await until(() => downloaded() === 3, "a refusal for another pack must leave this download available");
  const row = await until(async () => {
    const answer = await request(second, "GET", "kuvo/computers");
    return answer.json?.computers?.find(computer => computer.here)?.fleetUpdate?.canRetry;
  }, "the actual download failure must offer retry");
  assert.equal(row, true);
});

test("the computers list keeps the update visible from trial to settlement", { timeout: 45000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const make = name => computer(name, undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const here = await make("Standalone");
  const { version, hash, signed, updateEnv } = await fixtureReleaseFeed(t);
  const installed = "0.8.0-beta.1";
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  const running = here.start(binary, updateEnv);
  let resident = await running.ready();
  const rowInState = state => until(async () => {
    const answer = await request(resident, "GET", "kuvo/computers");
    const row = answer.json?.computers?.[0]?.fleetUpdate;
    return row?.state === state && { row, summary: answer.json.fleetUpdate };
  }, `the computers list must show ${state}`);
  const { row: failed, summary: warning } = await rowInState("cannot");
  assert.ok(warning, "the computers list must include the fleet warning");
  assert.deepEqual([warning.shown, warning.stage, warning.warning, warning.title, warning.detail, warning.note],
    [true, "failed", true, `Standalone can’t update to ${version}`, `Standalone: ${failed.reason}`, "0 of 1 up to date."]);

  // Hold the keeper's publication at its trial boundary until the resident describes it.
  const release = `versions/${version}-${hash.slice(0, 12)}`;
  const previous = path.join(here.home, "run/previous");
  write(path.join(here.home, release, "boxes.json"), signed);
  write(previous, `versions/${installed}-000000000000/bin`);
  write(path.join(here.home, "active-release"), `${release}/bin`);
  const { row: switching, summary: moving } = await rowInState("updating");
  assert.deepEqual(switching, {
    current: installed, target: version, targetSha256: hash, state: "updating", stage: "switching", canRetry: false,
    line: { words: `Switching to ${version}…`, tone: "working", phase: "switching", brief: "Switching…" },
  });

  assert.deepEqual([moving.shown, moving.stage, moving.phase, moving.title, moving.detail, moving.note],
    [true, "switching", "switching", `Switching to ${version} · 0 of 1 done`, "1 still on beta.1.", "1 still on beta.1."]);
  fs.unlinkSync(previous);
  const { row: done, summary: settled } = await rowInState("up-to-date");
  assert.deepEqual(done, {
    current: version, currentSha256: hash, target: version, targetSha256: hash, state: "up-to-date", canRetry: false,
    line: { words: `${version} · Up to date`, tone: "done", phase: "done", brief: "Up to date" },
  });
  assert.deepEqual([settled.shown, settled.phase, settled.title, settled.detail],
    [true, "done", `Up to date on ${version}`, undefined]);
  const record = path.join(here.home, "run/fleet-finished.json");
  const saved = readJSON(record);
  assert.equal(saved.target, version);
  assert.ok(Number.isFinite(saved.finishedAt));
  await running.stop();
  const resumed = here.start(binary, updateEnv);
  resident = await resumed.ready();
  const { summary: restarted } = await rowInState("up-to-date");
  assert.equal(restarted.shown, true);
  assert.deepEqual(readJSON(record), saved);
  await resumed.stop();
  const expiredReceipt = { ...saved, finishedAt: saved.finishedAt - 600_001 };
  write(record, encode(expiredReceipt));
  resident = await here.start(binary, updateEnv).ready();
  const { summary: expired } = await rowInState("up-to-date");
  assert.deepEqual([expired.phase, expired.shown], ["done", false]);
  assert.deepEqual(readJSON(record), expiredReceipt);
  const newComputer = await make("Already current");
  write(path.join(newComputer.home, release, "boxes.json"), signed);
  write(path.join(newComputer.home, "active-release"), `${release}/bin`);
  resident = await newComputer.start(binary, updateEnv).ready();
  const { summary: unseen } = await rowInState("up-to-date");
  assert.deepEqual([unseen.phase, unseen.shown], ["done", false]);
  assert.equal(fs.existsSync(path.join(newComputer.home, "run/fleet-finished.json")), false);
});

test("a machine refuses the Mac Helper's Stop request", async t => {
  const { computer } = await bench(t);
  const here = await computer("stop-machine", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const ready = await here.start().ready();
  const answer = await request(ready, "POST", "kuvo/box/stop", {});
  assert.equal(answer.status, 409, answer.text);
  assert.deepEqual(answer.json, { message: "Only Kuvo on a Mac, run by Kuvo Helper, is stopped this way." });
  assert.equal(fs.existsSync(path.join(here.home, "run/paused")), false);
});



// (The Rust box has no engine release to hold: OpenCode updates beside the one running, as a
// coding agent does.)
const noEngineHold = !boxBinary().typescript && "The Rust box has no engine release to hold: OpenCode updates side by side, as a coding agent.";

async function releaseHeldSession(t) {
  const binary = boxBinary();
  const { computer } = await bench(t);
  const here = await computer("release-queue-controls", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const session = "ses_releaseQueue";
  here.engine.sessions.push(sessionOf({ id: session, title: "Held work", directory: here.home }));
  here.engine.running.add(session);
  const ready = await here.start().ready();
  const run = path.join(here.home, "run");
  const now = Date.now();
  const change = { from: "0.0.0", to: "2.2.6", since: now, stage: "holding" };
  // Reopen the durable release state used by each implementation. No feed or
  // keeper changes are needed to exercise the normal queue and update routes.
  if (binary.typescript) {
    write(path.join(run, ".updating/pid"), String(process.pid));
    write(path.join(run, "update-engine-hold.json"), encode({ formatVersion: 1, ...change, holding: now, pid: process.pid }));
  } else {
    write(path.join(run, "fleet-engine-hold.json"), encode({ formatVersion: 1, ...change, release: "0.8.0:fixture",
      owner: { pid: process.pid, startIdentity: "fixture" }, retryAt: null }));
  }
  return { ...here, ready, session, route: `kuvo/sessions/${session}/queue`, app: { "x-kuvo-from": "app" } };
}

test("a release hold lets the waiting queue be edited without starting a turn", { skip: noEngineHold }, async t => {
  const { engine, ready, session, route, app } = await releaseHeldSession(t);
  const ids = ["msg_holdFirst", "msg_holdSecond", "msg_holdThird"];
  for (const id of ids) {
    const sent = await request(ready, "POST", `api/session/${session}/prompt`, { id, text: id, delivery: "queue" }, app);
    assert.equal(sent.status, 200, sent.text);
    assert.deepEqual(sent.json, { waits: true });
  }
  const pause = async () => {
    const held = await request(ready, "POST", route + "/hold", {}, app);
    assert.equal(held.status, 200, held.text);
    assert.equal(held.json.paused, true);
  };
  await pause();
  const now = await request(ready, "POST", `${route}/${ids[2]}/now`, {}, app);
  assert.equal(now.status, 200, now.text);
  assert.equal(now.json.paused, false);
  assert.deepEqual(now.json.waiting.map(row => row.id), [ids[2], ids[0], ids[1]]);
  await pause();
  const steer = await request(ready, "POST", `${route}/${ids[1]}/steer`, {}, app);
  assert.equal(steer.status, 200, steer.text);
  assert.equal(steer.json.paused, false);
  assert.deepEqual(steer.json.waiting.map(row => row.id), [ids[1], ids[2], ids[0]]);
  await pause();
  const resumed = await request(ready, "POST", route + "/resume", {}, app);
  assert.equal(resumed.status, 200, resumed.text);
  assert.equal(resumed.json.paused, false);
  assert.deepEqual(resumed.json.waiting.map(row => row.id), [ids[1], ids[2], ids[0]]);
  assert.equal((await request(ready, "POST", route + "/msg_missing/now", {}, app)).status, 404);
  assert.deepEqual(engine.messages.get(session) ?? [], []);
  assert.deepEqual(engine.inboxes.get(session) ?? [], []);
  assert.deepEqual(engine.interrupted, []);
});

test("the update status explains the engine release hold", { skip: noEngineHold }, async t => {
  const { ready, app } = await releaseHeldSession(t);
  const answer = await request(ready, "GET", "kuvo/update", undefined, app);
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json.engineChange, { stage: "holding", from: "0.0.0", to: "2.2.6",
    line: "Kuvo’s engine is updating once the running sessions finish. New messages wait and go right after." });
});

test("a release hold saves a raw prompt's inline attachment", { skip: noEngineHold }, async t => {
  const { engine, home, ready, session, app } = await releaseHeldSession(t);
  const id = "msg_heldAttachment";
  const words = "the attached note";
  const inline = { name: "note.txt", uri: "data:text/plain;base64," + Buffer.from(words).toString("base64") };
  const answer = await request(ready, "POST", `api/session/${session}/prompt`, { id, text: "Read the note", delivery: "queue", files: [inline] }, app);
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json, { waits: true });
  const root = path.join(home, "attachments", session);
  const saved = fs.readdirSync(root).map(folder => path.join(root, folder, "note.txt"));
  assert.equal(saved.length, 1);
  assert.equal(fs.readFileSync(saved[0], "utf8"), words);
  const payload = readJSON(path.join(home, "run/waiting", id + ".json"));
  assert.ok(payload.text.includes(saved[0]));
  assert.deepEqual(engine.messages.get(session) ?? [], []);
  assert.deepEqual(engine.inboxes.get(session) ?? [], []);
});

test("an unusable signed Rust executable leaves the earlier release and agent in place", t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust executable probe.");
  const { home, release, key, body, update } = box(t);
  const before = { pid: process.pid, version: "2.2.5", password: "fixture", port: 12345 };
  write(path.join(home, "run/engine.json"), encode(before));
  const tree = path.join(release, "tree");
  const program = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  const members = { [`bin/${program}`]: Buffer.from("fixture never runs"), "bin/box-version": Buffer.from(body.version + "\n"), ...windowsRuntimeFiles(binary) };
  for (const [file, bytes] of Object.entries(members)) write(path.join(tree, file), bytes, { mode: 0o700 });
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", launch: "rust", version: body.version, engine: body.engine,
    downgradeSafe: true, engines: [body.engine], files: Object.fromEntries(Object.entries(members).map(([file, bytes]) => [file, digest(bytes)])) }));
  const tar = path.join(release, "box.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 15000 }).status, 0);
  const pack = gzipSync(fs.readFileSync(tar));
  const descriptor = { ...body.pack, sha256: digest(pack) };
  const answer = update(envelope({ ...body, launch: "rust", pack: descriptor, packs: { [target]: descriptor } }, key), pack);
  assert.equal(answer.result, "failed");
  assert.equal(answer.version, body.version);
  assert.match(answer.message, /The new box doesn't run here/);
  assert.deepEqual(readJSON(path.join(home, "run/engine.json")), before);
  assert.equal(fs.readFileSync(path.join(home, "bin/box-version"), "utf8"), "0.8.0-beta.1\n");
  assert.equal(fs.existsSync(path.join(home, "run/fleet-ready.json")), false);
  assert.equal(fs.existsSync(path.join(home, "run/fleet-engine-hold.json")), false);
});

test("Rust prepares an otherwise valid signed release even when its legacy engine is unavailable", { timeout: 180000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("Uses the Rust fleet worker.");
  const { computer } = await bench(t);
  const here = await computer("Standalone", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const engine = "2.2.6";
  const installed = "0.8.0-beta.1";
  const version = "0.8.0";
  const executable = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  const files = {
    [`bin/${executable}`]: fs.readFileSync(binary.file),
    "bin/box-version": Buffer.from(version + "\n"),
    ...windowsRuntimeFiles(binary),
  };
  const tree = path.join(root, "tree");
  for (const [file, data] of Object.entries(files)) {
    write(path.join(tree, file), data, { mode: 0o700 });
  }
  write(path.join(tree, "box.json"), encode({
    kuvo: "box/1", launch: "rust", version, engine,
    files: Object.fromEntries(Object.entries(files).map(([file, data]) => [file, digest(data)])),
  }));
  const tar = path.join(root, "box.tar");
  const packed = spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
  assert.equal(packed.status, 0, packed.stderr);
  const bytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const standIn = process.platform === "win32" ? undefined : '#!/bin/sh\n[ "$1" = --version ]\n';
  const feed = await engineFeed(t, path.join(root, "engine"), standIn, { damageFirst: false });
  const unavailable = feed.archive + ".unavailable";
  fs.renameSync(feed.archive, unavailable);
  const system = process.platform === "win32" ? "windows" : process.platform;
  const architecture = process.arch === "arm64" ? "aarch64" : "x86_64";
  const { hash, updateEnv } = await fixtureReleaseFeed(t, bytes, { engines: { [system]: { [architecture]: feed.build } } });
  write(path.join(here.home, "bin/box-version"), installed + "\n");
  write(path.join(here.home, "run/engine.json"), encode({ ...here.engine.record, version: engine }));
  const child = here.start(binary, updateEnv);
  const resident = await child.ready();
  const release = path.join(here.home, "versions", `${version}-${hash.slice(0, 12)}`, "pack");
  await until(() => fs.existsSync(release), "the release must prepare without an engine download", 90000);
  assert.equal(digest(fs.readFileSync(release)), hash);
  assert.equal(fs.existsSync(feed.calls), false);
  assert.equal(fs.existsSync(path.join(here.home, "run/fleet-cannot.json")), false);

});

test("Rust prepares its target without changing the selected release and its keeper can start it", async t => {
  const { binary, home, key, release, body, update, env } = box(t);
  if (binary.typescript) return t.skip("A TypeScript stager still reads the additive manifest's legacy pack.");
  if (!target) return t.skip("This platform has no Rust release pack.");
  const executable = process.platform === "win32" ? "bin/kuvo-box.exe" : "bin/kuvo-box";
  const packRoot = path.join(release, "source");
  const version = "0.8.0";
  const runtime = windowsRuntimeFiles(binary);
  const members = { [executable]: fs.readFileSync(binary.file), "bin/box-version": Buffer.from(version + "\n"), ...runtime };
  const writeRuntime = folder => {
    for (const [name, bytes] of Object.entries(runtime)) write(path.join(folder, name), bytes, { mode: 0o700 });
  };
  for (const [name, bytes] of Object.entries(members)) write(path.join(packRoot, name), bytes, { mode: 0o700 });
  const engine = await engineFeed(t, release);
  const metadata = path.join(packRoot, "box.json");
  const system = { darwin: "darwin", linux: "linux", win32: "windows" }[process.platform];
  const architecture = process.arch === "arm64" ? "aarch64" : "x86_64";
  write(metadata, encode({
    kuvo: "box/1", version, launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(members).map(([name, bytes]) => [name, digest(bytes)])),
    [system]: { [architecture]: engine.build },
  }));
  const archive = (tree, name) => {
    const tar = path.join(release, `${name}.tar`);
    const archived = spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
    assert.equal(archived.status, 0, archived.stderr);
    const bytes = gzipSync(fs.readFileSync(tar), { level: 1 });
    write(path.join(release, `${name}.tar.gz`), bytes);
    return digest(bytes);
  };
  const file = path.join(release, "target.tar.gz");
  const hash = archive(packRoot, "target");
  const legacy = path.join(release, "legacy.tar.gz");
  write(legacy, "pack");
  // A shareable release requires a signed older bridge descriptor. This
  // target-selection scenario never launches that pack; its opaque bytes
  // and signature are synthetic, not a build of the retired box.
  const bridgeVersion = "0.8.0-beta.1";
  const bridgeName = `box-${bridgeVersion}.tar.gz`;
  const bridgeManifest = path.join(release, "bridge", "boxes.json");
  const bridgeBytes = fs.readFileSync(legacy);
  write(path.join(path.dirname(bridgeManifest), bridgeName), bridgeBytes);
  write(bridgeManifest, encode(envelope({ ...body, version: bridgeVersion,
    pack: { url: `https://example.invalid/${bridgeName}`, sha256: digest(bridgeBytes), size: bridgeBytes.length },
  }, key)));
  const signer = fileURLToPath(new URL("../../scripts/sign-box.mjs", import.meta.url));
  const entries = Object.values(targets).flatMap(name => [
    "--target", name, name === target ? file : legacy, `https://example.invalid/${name === target ? "target" : name}.tar.gz`,
  ]);
  const signing = spawnSync(process.execPath, [
    signer, version, legacy, body.pack.url, metadata, ...entries, "--bridge", bridgeManifest,
  ], {
    env: { ...isolatedEnv(release), KUVO_BOX_SPREADS: "1", KUVO_BOX_SIGNING_KEY: key.privateKey.export({ type: "pkcs8", format: "pem" }) },
    encoding: "utf8", timeout: 15000,
  });
  assert.equal(signing.status, 0, signing.stderr);
  const signed = JSON.parse(signing.stdout);
  const manifest = JSON.parse(Buffer.from(signed.manifest, "base64"));
  assert.equal(manifest.pack.sha256, body.pack.sha256);
  assert.deepEqual(Object.keys(manifest.packs).sort(), Object.values(targets).sort());
  const prepared = path.join(home, "versions", `${version}-${hash.slice(0, 12)}`);
  function keep(...args) {
    const called = spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
    assert.equal(called.status, 0, called.error?.message ?? called.stderr);
  }
  const initial = "versions/0.8.0-beta.1-000000000000";
  const unused = path.join(home, "versions/0.7.1-111111111111");
  const used = path.join(home, "versions/0.7.2-222222222222");
  const unrelated = path.join(home, "versions/notes");
  const priorRetirement = path.join(home, "versions/.retired-interrupted");
  for (const folder of [unused, used, unrelated, priorRetirement]) write(path.join(folder, "marker"), "kept data");
  const olderProgram = path.join(used, executable);
  write(olderProgram, members[executable], { mode: 0o700 });
  writeRuntime(used);
  const accountEntries = fs.readdirSync(env.HOME).sort();
  const tempEntries = fs.readdirSync(env.TMPDIR).sort();
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, initial, "box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.1", launch: "rust" }));
  write(path.join(home, initial, executable), members[executable], { mode: 0o700 });
  writeRuntime(path.join(home, initial));
  keep("select", `${initial}/bin`);
  let offer;
  let keeperEnv = env;
  if (process.platform === "win32") {
    const served = new Promise(resolve => { offer = resolve; });
    const feed = createServer(async (_req, res) => {
      await served;
      res.end(encode(signed));
    });
    feed.listen(0, "127.0.0.1");
    await once(feed, "listening");
    t.after(() => {
      offer();
      feed.close();
      feed.closeAllConnections();
    });
    keeperEnv = {
      ...env, KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`,
      KUVO_TEST_RELEASE_KEY: key.key,
    };
  }
  const keeper = launch(binary.file, ["keep"], keeperEnv, home);
  const serveRecord = path.join(home, "run/serve.json");
  async function readiness(previous) {
    return until(async () => {
      if (!fs.existsSync(serveRecord)) return;
      const record = readJSON(serveRecord);
      if (record.generation === previous) return;
      const reply = await request(record, "GET", "kuvo/info").catch(() => null);
      return reply?.status === 200 ? record : false;
    }, () => {
      const log = path.join(home, "run/serve.log");
      return `the selected release should answer kuvo/info\n${fs.existsSync(log) ? fs.readFileSync(log, "utf8") : keeper.log()}`;
    }, 25000);
  }
  try {
    const previous = await readiness();
    const installedEngine = path.join(home, "engine", body.engine, engine.executable);
    const brokenRoot = path.join(release, "failed-probe");
    const broken = process.platform === "win32" ? fs.readFileSync(process.execPath) : Buffer.from("#!/bin/sh\nexit 1\n");
    write(path.join(brokenRoot, executable), broken, { mode: 0o700 });
    write(path.join(brokenRoot, "bin/box-version"), members["bin/box-version"]);
    writeRuntime(brokenRoot);
    const contents = readJSON(metadata);
    contents.files[executable] = digest(broken);
    write(path.join(brokenRoot, "box.json"), encode(contents));
    const unusable = { url: "https://example.invalid/failed-probe.tar.gz", sha256: archive(brokenRoot, "failed-probe") };
    const unusableRelease = envelope({ ...manifest, packs: { ...manifest.packs, [target]: unusable } }, key);
    const brokenResult = update(unusableRelease);
    assert.equal(brokenResult.result, "failed");
    assert.match(brokenResult.message, /The new box doesn't run here\./);
    assert.equal(fs.existsSync(installedEngine), false);
    assert.equal(fs.existsSync(path.join(home, "run/fleet-ready.json")), false);
    assert.equal(readJSON(serveRecord).generation, previous.generation);
    const holderDir = path.join(home, "run/agents/retirement-fixture");
    const holdOpen = path.join(home, "run/retirement-fixture-open");
    write(holdOpen, "");
    const id = "0123456789ab";
    const holder = launch(olderProgram, ["hold", holderDir, id, "raw"], env, home, "pipe");
    const finishHolder = () => fs.rmSync(holdOpen, { force: true });
    t.after(async () => {
      finishHolder();
      await holder.stop();
    });
    holder.child.stdin.end(encode({ key: "fixture-only-key", spec: {
      command: [process.execPath, "-e", 'setInterval(() => { if (!require("node:fs").existsSync(process.argv[1])) process.exit(0); }, 25);', holdOpen],
      cwd: home, bridge: process.pid, orphan: 120000, linger: 100,
    } }));
    await until(() => fs.existsSync(path.join(holderDir, id + ".json")), () => holder.log());
    assert.equal(fs.existsSync(unused), true, "failed preparation leaves existing releases alone");
    const start = performance.now();
    for (let retry = 0; retry < 2; retry++) {
      assert.deepEqual(update(signed), { result: "waiting", version });
      assert.equal(fs.existsSync(unused), false, "a superseded release has been retired");
      assert.equal(fs.existsSync(priorRetirement), false, "an interrupted retirement is swept");
      assert.equal(fs.existsSync(path.join(unrelated, "marker")), true);
      assert.equal(fs.existsSync(path.join(home, initial, executable)), true);
      assert.equal(fs.existsSync(path.join(used, "marker")), retry === 0, "a running holder protects its own release");
      if (retry === 0) {
        assert.equal(holder.child.exitCode, null);
        finishHolder();
        await until(() => holder.child.exitCode !== null || holder.child.signalCode !== null, () => holder.log());
        assert.equal((await holder.exited).code, 0, holder.log());
      }
      assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8"), `${initial}/bin`);
      assert.equal(readJSON(serveRecord).generation, previous.generation);
      assert.deepEqual(readJSON(path.join(home, "run/fleet-ready.json")), { version, sha256: hash });
      assert.equal(readJSON(path.join(prepared, "box.json")).launch, "rust");
      assert.equal(digest(fs.readFileSync(path.join(prepared, executable))), digest(members[executable]));
    }
    t.diagnostic(`prepared and retried in ${Math.round(performance.now() - start)} ms`);
    assert.equal(fs.existsSync(engine.calls), false);
    assert.equal(fs.existsSync(installedEngine), false);
    const selected = `versions/${path.basename(prepared)}/bin`;
    const switching = performance.now();
    if (offer) offer();
    else keep("select", selected);
    await readiness(previous.generation);
    await until(() => !fs.existsSync(path.join(home, "run/previous")), "the keeper should confirm the trial");
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8"), selected);
    t.diagnostic(`selected and confirmed in ${Math.round(performance.now() - switching)} ms`);
  } finally {
    try {
      keep("off");
      await until(() => keeper.child.exitCode !== null, () => keeper.log(), 15000);
    } finally {
      await keeper.stop();
    }
  }
  write(path.join(home, "desktop/identity.json"), "{}");
  const uninstall = spawnSync(binary.file, ["uninstall"], { env, cwd: home, encoding: "utf8", timeout: 15000 });
  assert.equal(uninstall.status, 0, uninstall.error?.message ?? uninstall.stdout + uninstall.stderr);
  assert.equal(JSON.parse(uninstall.stdout).result, "uninstalled");
  assert.deepEqual(JSON.parse(uninstall.stdout).left, [home]);
  assert.equal(fs.existsSync(path.join(home, "desktop/identity.json")), false);
  assert.deepEqual(fs.readdirSync(env.HOME).sort(), accountEntries);
  assert.deepEqual(fs.readdirSync(env.TMPDIR).sort(), tempEntries);
});

const staleReleaseTestMs = failoverTestMs + 150_000 + 90_000;
test("a returning computer refreshes stale release announcements while ordinary mail gets through", { timeout: staleReleaseTestMs }, t => fleetRun(t, { staleReleaseFacts: true, shellKeepers: true }));
test("the updated main catches up a returning older release after its first announcements are lost", { timeout: staleReleaseTestMs }, t => fleetRun(t, { staleReleaseFacts: true, olderStaleReceiver: true, shellKeepers: true }));
test("the shell keepers wait for a preparing member, then an offline computer catches up", { timeout: failoverTestMs }, t => fleetRun(t, { shellKeepers: true }));
test("a new main finishes a prepared release after the old main goes away", { timeout: failoverTestMs }, t => fleetRun(t, { failover: true }));
async function referenceMailCodec(t) {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  const isolated = { ...isolatedEnv(root), KUVO_HOME: path.join(root, "box") };
  const before = Object.fromEntries(Object.keys(isolated).map(key => [key, process.env[key]]));
  Object.assign(process.env, isolated);
  const wireFixture = releasedFixture("kuvo-link.js");
  let wireAPI;
  try { wireAPI = await import(pathToFileURL(wireFixture).href); }
  finally {
    for (const [key, value] of Object.entries(before)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
  return wireAPI;
}

async function releaseMailPeer(t, relay, observer, seed) {
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await referenceMailCodec(t);
  const wire = relay.device(Buffer.alloc(32, 50 + seed));
  t.after(() => wire.leave());
  const address = Buffer.from(observer.address, "base64url");
  const key = Buffer.from(observer.key, "base64url"), secret = Buffer.alloc(32, seed);
  async function receiveField(field, match) {
    const deadline = Date.now() + 12000;
    while (Date.now() < deadline) {
      const packet = readFrame((await wire.next(Math.max(1, deadline - Date.now()))).subarray(17));
      if (packet?.kind !== Frame.mail) continue;
      const value = field(JSON.parse(openOneWay(packet.body, secret, key).payload));
      if (value && match(value)) return value;
    }
    assert.fail("the expected signed peer mail did not arrive");
  }
  return {
    leave: () => wire.leave(),
    ready: () => until(() => relay.has(address), "the resident must connect"),
    offline: () => until(() => !relay.has(address), "the earlier resident must disconnect"),

    send: release => wire.send(address, frame(Frame.mail, 0, sealOneWay(encode({ at: Date.now(), release }), secret, key).message)),
    announce: computer => wire.send(address, frame(Frame.mail, 0, sealOneWay(encode({ at: Date.now(), agents: { at: Date.now(), list: [], computer } }), secret, key).message)),
    activity: rows => wire.send(address, frame(Frame.mail, 0, sealOneWay(encode({ at: Date.now(), activity: { at: Date.now(), part: 0, total: 1, rows } }), secret, key).message)),
    receive: match => receiveField(payload => payload.release, match),
    receiveComputer: match => receiveField(payload => payload.agents?.computer, match),
  };
}

test("release mail sends the signed pack for a computer with a different target", { timeout: 45000 }, async t => {
  const binary = boxBinary();
  const wireFixture = releasedFixture("kuvo-link.js");
  if (binary.typescript || !fs.existsSync(wireFixture)) return t.skip("Uses the Rust target-pack mail with a reference wire peer.");
  const { computer, relay } = await bench(t);
  const here = await computer("Mixed target holder");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const version = "0.8.0";
  const localBytes = Buffer.from("this computer's signed pack");
  const foreignBytes = Buffer.alloc(70013, 42);
  const foreignTarget = target === "x86_64-unknown-linux-musl" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-musl";
  const key = keypair();
  let signed, downloads = 0, online = true, damaged = true;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") return res.end(signed);
    if (req.url === "/foreign.tar.gz") {
      downloads++;
      return online ? res.end(damaged ? Buffer.from("damaged") : foreignBytes) : res.writeHead(404).end();
    }
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const local = { url: `${url}/local.tar.gz`, sha256: digest(localBytes) };
  const foreign = { url: `${url}/foreign.tar.gz`, sha256: digest(foreignBytes) };
  signed = encode(envelope({ kuvo: "box/1", version, engine: "2.2.6", spreads: true, launch: "rust",
    pack: local, packs: { [target]: local, [foreignTarget]: foreign } }, key));
  const selected = `versions/${version}-${local.sha256.slice(0,12)}/bin`;
  const folder = path.join(here.home, path.dirname(selected));
  write(path.join(here.home, "active-release"), selected + "\n");
  write(path.join(folder, "boxes.json"), signed);
  write(path.join(folder, "pack"), localBytes);
  write(path.join(folder, "bin/box-version"), version + "\n");
  const updateEnv = { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  let child = here.start(binary, updateEnv);
  const peer = await releaseMailPeer(t, relay, main, 2);
  const resident = await child.ready();
  await peer.ready();
  peer.announce({ kuvo: version, releaseTarget: foreignTarget, installedSha256: foreign.sha256 });
  const heard = path.join(here.home, "run/peer-agents.json");
  await until(() => fs.existsSync(heard) && readJSON(heard)[member.key]?.computer?.releaseTarget === foreignTarget,
    "the holder should hear its member before the request");
  const { send, receive } = peer;
  const header = async sha256 => {
    send({ want: version, sha256 });
    try { return await receive(value => value.version === version && (value.none || value.boxes)); }
    catch (error) { throw new Error(`${error.message} for ${sha256 === local.sha256 ? "local" : "foreign"}\n${child.log()}`, { cause: error }); }
  };
  await until(async () => (await request(resident, "GET", "kuvo/setup")).json.computers.length === 2,
    "the local resident must publish the two-computer setup");
  assert.equal((await header(local.sha256)).size, localBytes.length);
  assert.deepEqual(await header(digest("not in the signed manifest")), { version, none: true });
  assert.equal(downloads, 0);
  assert.deepEqual(await header(foreign.sha256), { version, none: true });
  assert.equal(downloads, 1);
  assert.equal(fs.existsSync(path.join(folder, `relay-pack-${foreign.sha256}`)), false);
  damaged = false;
  const offered = await header(foreign.sha256);
  assert.equal(offered.boxes, signed.toString());
  assert.equal(offered.size, foreignBytes.length);
  assert.equal(downloads, 2);
  const chunks = [];
  for (let part = 0; part * 30000 < foreignBytes.length; part++) {
    send({ version, sha256: foreign.sha256, part });
    const answer = await receive(value => value.version === version && value.i === part && value.d);
    assert.equal(answer.sha256, foreign.sha256);
    chunks.push(Buffer.from(answer.d, "base64"));
  }
  assert.deepEqual(Buffer.concat(chunks), foreignBytes);
  online = false;
  assert.equal((await header(local.sha256)).size, localBytes.length);
  assert.equal((await header(foreign.sha256)).size, foreignBytes.length);
  // A hash-less legacy request cannot receive an earlier foreign response.
  send({ version, part: 0 });
  assert.deepEqual(Buffer.from((await receive(value => value.version === version && value.i === 0 && value.d)).d, "base64"), localBytes);
  const earlier = readJSON(heard)[member.key].at;
  await child.stop();
  await peer.offline();
  child = here.start(binary, updateEnv);
  const restarted = await child.ready();
  await peer.ready();
  peer.announce({ kuvo: version, releaseTarget: foreignTarget, installedSha256: foreign.sha256 });
  await until(() => readJSON(heard)[member.key]?.at > earlier, "the restarted holder must hear its member");
  assert.ok(fs.existsSync(path.join(folder, `relay-pack-${foreign.sha256}`)));
  assert.equal((await request(restarted, "GET", "kuvo/setup")).json.computers.length, 2);
  assert.equal((await request(restarted, "GET", "kuvo/update")).json.version, version);
  assert.equal((await header(local.sha256)).size, localBytes.length);
  assert.equal((await header(foreign.sha256)).size, foreignBytes.length);
  assert.equal(downloads, 2, "the donor retains the verified bytes across restart while the pack URL is unavailable");
  assert.equal(fs.readFileSync(path.join(here.home, "active-release"), "utf8").trim(), selected);
  assert.deepEqual(fs.readFileSync(path.join(folder, "pack")), localBytes);
});
for (const appOffer of [false, true]) test(appOffer
  ? "a main prepares its own signed pack from a member that has only offered it"
  : "a computer prepares its own signed pack from a holder on another target",
{ timeout: releaseReturnMs + firstPreparationMs }, async t => {
  const binary = boxBinary();
  const wireFixture = releasedFixture("kuvo-link.js");
  if (binary.typescript || !fs.existsSync(wireFixture)) return t.skip("Uses Rust target-pack mail with a reference wire peer.");
  const { computer, relay } = await bench(t);
  const here = await computer("Mixed target recipient");
  const { main, member } = seedPeerSetup(here.home, relay.url, appOffer ? 1 : 2);
  const version = "0.8.0", previous = "0.8.0-beta.1";
  const program = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  const release = path.join(here.env.HOME, "release");
  const tree = path.join(release, "tree");
  const files = { [`bin/${program}`]: fs.readFileSync(binary.file), "bin/box-version": Buffer.from(version + "\n"), ...windowsRuntimeFiles(binary) };
  if (process.platform !== "win32") {
    for (const name of ["kuvo-start", "kuvo-setsid"]) files[`bin/${name}`] = fs.readFileSync(new URL(`../../box/resources/keeper/${name}`, import.meta.url));
  }
  for (const [file, bytes] of Object.entries(files)) write(path.join(tree, file), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(tree, "bin/opencode-plugins"));
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: "2.2.6",
    files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])) }));
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const pack = gzipSync(fs.readFileSync(tar), { level: 1 });
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const system = process.platform === "win32" ? "windows" : process.platform;
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  const feed = createServer((_req, res) => res.writeHead(404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const local = { url: `${url}/local.tar.gz`, sha256: digest(pack) };
  const foreignTarget = target === "x86_64-unknown-linux-musl" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-musl";
  const foreign = { url: `${url}/foreign.tar.gz`, sha256: digest("other architecture bytes") };
  const key = keypair();
  const signed = encode(envelope({ kuvo: "box/1", version, engine: "2.2.6", spreads: true, launch: "rust",
    pack: foreign, packs: { [target]: local, [foreignTarget]: foreign }, [system]: { [arch]: engine.build } }, key)).toString();
  write(path.join(here.home, "bin/box-version"), previous + "\n");
  write(path.join(here.home, "run/engine.json"), encode({ ...here.engine.record, version: "2.2.6" }));
  const child = here.start(binary, { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key });
  const donor = await releaseMailPeer(t, relay, appOffer ? main : member, appOffer ? 2 : 1);
  await child.ready();
  await donor.ready();
  donor.announce({ kuvo: previous, releaseTarget: foreignTarget, candidate: version, releaseManifest: signed,
    ...(!appOffer && { staged: { version, sha256: foreign.sha256 } }) });
  const asked = await donor.receive(value => value.want === version);
  assert.deepEqual(asked, { want: version, sha256: local.sha256 });
  donor.send({ version, sha256: local.sha256, boxes: signed, size: pack.length });
  const served = new Set();
  const parts = Math.ceil(pack.length / 30000);
  while (served.size < parts) {
    const { part, sha256 } = await donor.receive(value => value.version === version && Number.isInteger(value.part));
    assert.equal(sha256, local.sha256);
    const start = part * 30000;
    assert.ok(start < pack.length);
    donor.send({ version, sha256, i: part, d: pack.subarray(start, start + 30000).toString("base64") });
    served.add(part);
  }
  const marker = path.join(here.home, "run/fleet-ready.json");
  await until(() => {
    const failed = path.join(here.home, "run/fleet-cannot.json");
    if (fs.existsSync(failed)) assert.fail(fs.readFileSync(failed, "utf8"));
    return fs.existsSync(marker);
  }, () => `the requested target was not prepared\n${child.log()}`, firstPreparationMs);
  assert.deepEqual(readJSON(marker), { version, sha256: local.sha256 });
  const retained = path.join(here.home, `versions/${version}-${local.sha256.slice(0, 12)}`);
  assert.equal(digest(fs.readFileSync(path.join(retained, "pack"))), local.sha256);
  assert.equal(fs.readFileSync(path.join(retained, "boxes.json"), "utf8"), signed);
  assert.equal(fs.readFileSync(path.join(here.home, "bin/box-version"), "utf8").trim(), previous);
  assert.equal(fs.existsSync(path.join(here.home, `versions/${version}-${foreign.sha256.slice(0,12)}`)), false);
});

test("the main takes a signed release from a member already running it", { timeout: failoverTestMs }, t => fleetRun(t, { aheadMember: true }));
test("a release pulled over relay reports its checked progress on both computers", { timeout: failoverTestMs }, t => fleetRun(t, { aheadMember: true, pullProgress: true }));
test("peer transfer keeps its checked progress after the first holder times out", { timeout: failoverTestMs + peerTransferMs },
  t => fleetRun(t, { aheadMember: true, pullProgress: true, secondSource: true }));
test("a slow member can catch up after the main's preparation deadline", { timeout: 180000 }, t => fleetRun(t, { shellKeepers: true, stageDeadline: true }));
test("a TypeScript beta computer that missed the switch catches up to Rust", { timeout: failoverTestMs }, t => fleetRun(t, { returningTypescript: true }));
test("a member fetches the release from the feed when its main can't reach it, and the update completes", { timeout: failoverTestMs }, t => fleetRun(t, { memberFeed: true }));
test("a computer back while its main is away waits quietly, then catches up when the main returns", { timeout: 240000 }, t => fleetRun(t, { mainAway: true }));
test("a TypeScript beta back while the Rust main is away waits quietly, then catches up", { timeout: failoverTestMs + 60000 }, t => fleetRun(t, { returningTypescript: true, mainAway: true }));
test("the deployed beta back while the Rust main is away waits, then takes the bridge and Rust", { timeout: bridgeTestMs + 60000 }, t => fleetRun(t, { returningTypescript: true, bridgeBeta: true, mainAway: true }));
test("the deployed beta refuses a direct Rust pack", { timeout: failoverTestMs }, t => fleetRun(t, { returningTypescript: true, expectRefusal: true }));
test("the deployed beta takes the bridge before joining a Rust fleet", { timeout: bridgeTestMs }, t => fleetRun(t, { returningTypescript: true, bridgeBeta: true }));

// Rehearse a real predecessor-to-candidate switch with held agents and a sizeable
// pre-main queue. The native keeper publishes the same handover marker as the
// shell updater (a bare manual stop --switch would not publish that marker).
test("a member starts after switching releases with a large older Work Queue", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const predecessor = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (binary.typescript || process.platform === "win32" || !predecessor) {
    return t.skip("Supply the previous Rust release executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.");
  }
  const { computer, relay } = await bench(t);
  const main = await computer("Studio", binary, () => ({
    PATH: "/usr/bin:/bin", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json",
  }));
  const member = await computer("Lab", boxBinary(predecessor), () => ({}), { canonical: true });
  seedPeerSetup(main.home, relay.url, 1);
  seedPeerSetup(member.home, relay.url, 2);
  const home = member.home;
  // Stress above the Mini's 5,905 versions so the old quadratic replay
  // can also exhaust the real trial deadline on a faster or less busy host.
  const { id: artifact, updated, longest } = seedLongOutputHistory(home, { longest: 9000 });
  const run = path.join(home, "run");
  const old = "versions/0.8.0-beta.56-111111111111/bin";
  const next = "versions/0.8.0-beta.57-222222222222/bin";
  for (const [relative, version, program] of [[old, "0.8.0-beta.56", predecessor], [next, "0.8.0-beta.57", binary.file]]) {
    const bin = path.join(home, relative);
    write(path.join(bin, "kuvo-start"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
    write(path.join(bin, "kuvo-setsid"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url)), { mode: 0o700 });
    fs.copyFileSync(program, path.join(bin, "kuvo-box"));
    fs.chmodSync(path.join(bin, "kuvo-box"), 0o700);
    write(path.join(bin, "box-version"), version + "\n");
    write(path.join(bin, "../box.json"), JSON.stringify({ kuvo: "box/1", launch: "rust", version, engine: "2.2.6" }));
    fs.mkdirSync(path.join(bin, "opencode-plugins"));
  }
  write(path.join(home, "active-release"), old);
  const stamp = { at: 1760000000000, by: { user: true } };
  const rows = Array.from({ length: 1186 }, (_, n) => ({
    id: "wqi_" + String(n).padStart(20, "0"), title: "Old item " + n, owner: "usr_you",
    status: "todo", order: n, created: stamp, updated: stamp, body: "Notes from earlier work. ".repeat(100),
  }));
  // The Mini's old queue also had about 120 MiB of attachments. Use generated
  // bytes, never a copy of the user's saved queue or files.
  for (let n = 0; n < 272; n++) {
    const name = "attachment.bin", size = n === 0 ? 12852400 : 420000;
    const row = rows[n];
    row.files = [{ name, size, type: "application/octet-stream", at: stamp.at }];
    write(path.join(run, "work-queue/files", row.id, name), Buffer.alloc(size, n % 251));
  }
  write(path.join(run, "work-queue/model.json"), JSON.stringify({ formatVersion: 1, model: 2 }));
  write(path.join(run, "work-queue/queues/usr_you.json"), JSON.stringify({ formatVersion: 1, owner: "usr_you", items: rows }));
  const tools = path.join(member.env.HOME, "tools");
  for (const name of ["launchctl", "caffeinate"]) write(path.join(tools, name), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  const codexBin = standInCodex(member.env.HOME);
  const codexSession = "ses_codex_large_queue";
  const claudeSession = "ses_claude_large_queue";
  seedCodexSession(home, codexSession, { permissions: askFirst });
  seedSession(home, claudeSession);
  write(path.join(member.env.HOME, "codex-script.json"), JSON.stringify({ "wait across update": [
    ["item/started", { item: { type: "commandExecution", id: "c1", command: "make" } }],
    { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "make" }] },
    ["item/completed", { item: { type: "commandExecution", id: "c1", command: "make", status: "completed", exitCode: 0 } }],
  ] }));
  const questions = [{ question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea" }, { label: "Coffee" }], multiSelect: false }];
  write(path.join(member.env.HOME, "claude-script.json"), JSON.stringify({ "wait across update": [
    canUse("q1", "AskUserQuestion", { questions }, "toolu_q1"),
    { reply: "q1", allow: [result(["$UUID"])] },
  ] }));
  const claude = claudeEnvironment(binary, home, member.env, { turns: true });
  const env = { ...claude, PATH: [tools, codexBin, claude.PATH].join(":"), KUVO_HOME: home,
    CODEX_HOME: path.join(member.env.HOME, ".codex"), KUVO_CODEX_ROOT: member.env.HOME,
    KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_KEEP_ROUND: "1",
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json" };
  const keeper = launch(binary.file, ["keep"], env, home);
  const log = () => keeper.log() + "\n" + (fs.existsSync(path.join(run, "serve.log")) ? fs.readFileSync(path.join(run, "serve.log"), "utf8").slice(-3000) : "");
  const ready = before => until(async () => {
    if (before && fs.existsSync(path.join(run, "update-cannot"))) {
      throw new Error("The trial rolled back: " + fs.readFileSync(path.join(run, "update-cannot"), "utf8") + "\n" + log());
    }
    try {
      const record = readJSON(path.join(run, "serve.json"));
      if (record.pid === before) return;
      return (await request(record, "GET", "kuvo/info", undefined, {}, 2000)).status === 200 && record;
    } catch {}
  }, () => "member did not start\n" + log(), keeperTrialMs + 15000);
  const control = (...args) => spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 30000 });
  try {
    const first = await ready();
    const oldOutput = await request(first, "GET", "kuvo/artifacts/" + artifact, undefined, headers);
    assert.equal(oldOutput.status, 200, oldOutput.text);
    assert.equal(oldOutput.json.versions.length, longest);
    const route = session => "kuvo/agents/api/session/" + session;
    for (const session of [codexSession, claudeSession]) {
      const asked = await request(first, "POST", route(session) + "/prompt", { id: "msg_" + session, text: "wait across update" }, headers);
      assert.equal(asked.status, 200, asked.text);
    }
    const asks = async record => {
      const codex = (await request(record, "GET", route(codexSession) + "/permission", undefined, headers)).json?.data?.[0];
      const claude = (await request(record, "GET", route(claudeSession) + "/form", undefined, headers)).json?.data?.[0];
      return codex && claude && [codex.id, claude.id];
    };
    const initialAsks = await until(() => asks(first), "Both held turns must be awaiting an answer");
    const initialHolders = holderRecords(home).map(row => row.pid).sort();
    assert.equal(initialHolders.length, 2);
    const primary = main.start();
    const mainRecord = await primary.ready();
    assert.equal((await request(mainRecord, "GET", "kuvo/info")).status, 200);
    const switched = control("select", next);
    assert.equal(switched.status, 0, switched.stderr);
    const began = performance.now();
    const second = await ready(first.pid);
    await until(() => !fs.existsSync(path.join(run, "previous")), () => "keeper didn't confirm\n" + log(), keeperTrialMs);
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), next);
    assert.equal(fs.existsSync(path.join(run, "update-cannot")), false);
    const elapsed = Math.round(performance.now() - began);
    assert.ok(elapsed < 60000, "The trial must not spend " + elapsed + " ms replaying a long Outputs history");
    const newOutput = await request(second, "GET", "kuvo/artifacts/" + artifact, undefined, headers);
    assert.equal(newOutput.status, 200, newOutput.text);
    assert.equal(newOutput.json.versions.length, longest);
    assert.equal(newOutput.json.versions[0].edits, 2);
    assert.equal(newOutput.json.versions.at(-1).n, longest);
    assert.equal(newOutput.json.updated, Date.parse(updated) / 1000);
    const milestone = fs.readFileSync(path.join(run, "update-startup-progress"), "utf8").trim().split("\n");
    assert.deepEqual(milestone, [String(second.pid), next, second.generation, "Serving local health requests"]);
    assert.deepEqual(await until(() => asks(second), () => "Both held turns must survive the switch\n" + log(), 30000), initialAsks);
    assert.deepEqual(holderRecords(home).map(row => row.pid).sort(), initialHolders);
    await until(() => log().includes("Work Queue: sending this computer's 1186 items"), () => "member did not begin the migration\n" + log(), 30000);
    t.diagnostic("new resident confirmed in " + elapsed + " ms, PID " + second.pid + "\n" + log());
  } finally {
    control("off");
    await keeper.stop();
    await stopFixtureHolders(home);
  }
});

test("resident-info explains which step a non-answering release reached", async t => {
  const binary = boxBinary();
  if (binary.typescript) return t.skip("The Rust keeper checks its resident's generation.");
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(root, "box");
  privateWindowsHome(home);
  const server = createServer(() => {}); // The listening port does not answer HTTP.
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.closeAllConnections(); server.close(); });
  const selected = "versions/0.8.0-beta.57-222222222222/bin";
  const generation = "476637ce-e01a-4bcf-8370-a997775021b6";
  const pid = process.pid;
  write(path.join(home, "active-release"), selected);
  write(path.join(home, "run/serve.json"), JSON.stringify({
    formatVersion: 1, pid, port: server.address().port, password: "fixture", kept: false,
    startedAt: Date.now(), generation,
  }));
  write(path.join(home, "run/link.version"), "0.8.0");
  const milestone = path.join(home, "run/update-startup-progress");
  write(milestone, [pid, selected, generation, "Opening the Work Queue", ""].join("\n"));
  const probe = () => spawnSync(binary.file, ["resident-info", String(pid)], {
    cwd: home, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 10000,
  });
  const failed = probe();
  assert.equal(failed.status, 1, failed.stderr);
  assert.match(failed.stderr, /No resident answered the local health request; last startup step: Opening the Work Queue/);
  // A stale milestone with the same PID but a different generation is not evidence.
  write(milestone, [pid, selected, "376637ce-e01a-4bcf-8370-a997775021b6", "Old startup", ""].join("\n"));
  const stale = probe();
  assert.equal(stale.status, 1, stale.stderr);
  assert.match(stale.stderr, /No resident answered the local health request/);
  assert.doesNotMatch(stale.stderr, /last startup step/);
});

test("the shell keeper records a failed first Rust launch without selecting TypeScript again", async t => {
  if (boxBinary().typescript || process.platform === "win32") {
    return t.skip("This boundary is the Unix keeper's one-time Rust switch.");
  }
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = fs.readFileSync(fileURLToPath(new URL("../../box/resources/keeper/kuvo-start", import.meta.url)), "utf8")
    .replaceAll("@ENGINE@", "2.2.6");
  const previous = "versions/0.8.0-beta.1-000000000000/bin";
  const selected = "versions/0.8.0-123456789abc/bin";
  for (const relative of [previous, selected]) {
    write(path.join(home, relative, "kuvo-start"), starter, { mode: 0o700 });
  }
  write(path.join(home, selected, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(selected, path.join(home, "bin"));
  const keep = path.join(home, "bin/kuvo-start");
  write(path.join(home, "run/previous"), previous + "\n");
  write(path.join(home, "run/serve.log"), "Synthetic failure from the trial\n");
  const tools = path.join(root, "tools");
  write(path.join(tools, "date"), `#!/bin/sh
if [ -e "$KUVO_FIXTURE_CLOCK" ]; then echo 1121; else touch "$KUVO_FIXTURE_CLOCK"; echo 1000; fi
`, { mode: 0o700 });
  write(path.join(tools, "sync"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const keeper = launch(process.execPath, ["-e", "process.stdin.resume()", keep], env, home);
  try {
    await until(() => spawnSync("/bin/ps", ["-ww", "-o", "command=", "-p", String(keeper.child.pid)], {
      encoding: "utf8",
    }).stdout?.includes(keep), "the stand-in keeper must own the trial");
    write(path.join(home, "run/box.pid"), String(keeper.child.pid) + "\n");
    const judged = spawnSync("/bin/sh", [keep, "start-guard", selected, String(keeper.child.pid)], {
      cwd: home,
      env: { ...env, PATH: `${tools}:${env.PATH}`, KUVO_FIXTURE_CLOCK: path.join(root, "clock") },
      encoding: "utf8", timeout: 10000,
    });
    assert.equal(judged.status, 1, judged.error?.message ?? judged.stdout + judged.stderr);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), selected);
    assert.equal(fs.readFileSync(path.join(home, "run/update-cannot"), "utf8"), "1121 0.8.0 123456789abc\n");
    assert.match(fs.readFileSync(path.join(home, "run/update-cannot-reason"), "utf8"), /0\.8\.0 123456789abc.*120 seconds.*no resident answered/is);
    assert.equal(fs.readFileSync(path.join(home, "run/update-cannot-log"), "utf8"),
      "1121 0.8.0 123456789abc\nSynthetic failure from the trial\n");
    assert.equal(fs.existsSync(path.join(home, "run/previous")), false);
  } finally {
    await keeper.stop();
  }
});

async function fleetRun(t, { failover, returningTypescript, shellKeepers, bridgeBeta, expectRefusal, aheadMember, stageDeadline, pullProgress, secondSource, mainAway, memberFeed, staleReleaseFacts, olderStaleReceiver }) {
  const binary = boxBinary();
  const windows = process.platform === "win32";
  if (binary.typescript || (windows && !failover && !aheadMember)) {
    return t.skip("This fixture needs the corresponding Rust keeper.");
  }
  if (staleReleaseFacts && !fs.existsSync(releasedFixture("kuvo-link.js"))) {
    return t.skip("Uses the reference wire decoder to drop only the release announcements.");
  }
  const olderReceiver = olderStaleReceiver && process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (olderStaleReceiver && !olderReceiver) return t.skip("Supply the previous Rust executable.");
  const deployed = bridgeBeta || expectRefusal;
  const typescript = deployed ? process.env.KUVO_CONFORMANCE_DEPLOYED_TS_BIN : (process.env.KUVO_CONFORMANCE_TS_BIN || releasedFixture("kuvo-link.js"));
  const previousKeeper = deployed && process.env.KUVO_CONFORMANCE_DEPLOYED_TS_KEEPER;
  const previousVersion = deployed && "0.8.0-beta.48";
  const bridgeLink = process.env.KUVO_CONFORMANCE_TS_BIN || releasedFixture("kuvo-link.js");
  const bridgeAgents = process.env.KUVO_CONFORMANCE_TS_AGENTS || releasedFixture("kuvo-agents.js");
  if (deployed && (!typescript || !previousKeeper)) return t.skip("Supply the deployed beta bundle and keeper.");
  if (returningTypescript && (!typescript || !fs.existsSync(typescript))) return t.skip("Supply the TypeScript bundle.");
  if (bridgeBeta && (!fs.existsSync(bridgeLink) || !fs.existsSync(bridgeAgents))) return t.skip("Supply the bridge beta's link and agents bundles.");
  const { release, key, body } = box(t);
  const { computer, leases, relay } = await bench(t);
  const create = name => computer(name, undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const [main, member, away] = await Promise.all([create("Studio"), create("Lab"), create("Away")]);
  const old = main.start();
  const before = main.connect(await old.ready());
  const setup = await before("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  for (const peer of [member, away]) {
    const invite = await before("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.json.setup), "the main must hold a relay lease");
    const joined = await peer.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  await until(async () => (await before("GET", "kuvo/setup")).json.computers.length === 3,
    "enrollment should have reached the main");
  await old.stop();

  const version = "0.8.0";
  const program = windows ? "kuvo-box.exe" : "kuvo-box";
  const executable = fs.readFileSync(binary.file);
  const packRoot = path.join(release, "fleet-source");
  const keeperFile = name => fileURLToPath(new URL(`../../box/resources/keeper/${name}`, import.meta.url));
  const starter = fs.readFileSync(keeperFile("kuvo-start"), "utf8").replaceAll("@ENGINE@", body.engine);
  const setsid = fs.readFileSync(keeperFile("kuvo-setsid"));
  const launcher = bridgeBeta && fs.readFileSync(keeperFile("kuvo-launch"), "utf8").replaceAll("@ENGINE@", body.engine);
  const files = {
    [`bin/${program}`]: executable,
    "bin/box-version": Buffer.from(version + "\n"),
    ...windowsRuntimeFiles(binary),
    ...(!windows && { "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid }),
  };
  for (const [file, bytes] of Object.entries(files)) write(path.join(packRoot, file), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(packRoot, "bin/opencode-plugins"));
  write(path.join(packRoot, "box.json"), encode({
    kuvo: "box/1", version, launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])),
  }));
  const packFile = path.join(release, "fleet.tar");
  const archived = spawnSync("tar", ["cf", packFile, "-C", packRoot, "box.json", "bin"], { encoding: "utf8" });
  assert.equal(archived.status, 0, archived.stderr);
  const pack = gzipSync(fs.readFileSync(packFile), { level: 1 });
  const hash = digest(pack);
  const selected = `versions/${version}-${hash.slice(0, 12)}/bin`;
  const bridgeVersion = "0.8.0-beta.49";
  let bridgePack, bridgeHash;
  if (bridgeBeta) {
    const tree = path.join(release, "bridge-source");
    const files = {
      "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid, "bin/kuvo-launch": launcher,
      "bin/box-version": bridgeVersion + "\n",
      "bin/kuvo-link.js": fs.readFileSync(bridgeLink), "bin/kuvo-agents.js": fs.readFileSync(bridgeAgents),
    };
    for (const [file, bytes] of Object.entries(files)) write(path.join(tree, file), bytes, { mode: 0o700 });
    write(path.join(tree, "box.json"), encode({
      kuvo: "box/1", version: bridgeVersion, engine: body.engine,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])),
    }));
    const archive = path.join(release, "bridge.tar");
    const done = spawnSync("tar", ["cf", archive, "-C", tree, "box.json", "bin"], { encoding: "utf8" });
    assert.equal(done.status, 0, done.stderr);
    bridgePack = gzipSync(fs.readFileSync(archive), { level: 1 });
    bridgeHash = digest(bridgePack);
  }
  const waiting = [];
  let hold = true;
  let retryDownload = false;
  let peerOnly = Boolean(aheadMember);
  let memberFetches = 0;
  let refusedPacks = 0;
  let refusedBridges = 0;
  let downloads = 0;
  let holdChecks = false;
  let heldChecks = 0;
  let signedBridgeRelease;
  const descriptor = () => ({ url: `http://127.0.0.1:${feed.address().port}/fleet.tar.gz`, sha256: hash });
  const signedTarget = () => {
    const pack = descriptor();
    return envelope({ ...body, pack, launch: "rust", packs: { [target]: pack } }, key);
  };
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") {
      if (aheadMember) return res.writeHead(404).end();
      if (holdChecks) {
        heldChecks += 1;
        return;
      }
      res.end(encode(signedBridgeRelease ?? signedTarget()));
    } else if (req.url === "/fleet.tar.gz") {
      // (The member's fetch has it; the main can't reach the feed, so another download is refused.)
      if (memberFeed) {
        if (memberFetches++ === 0) return res.end(pack);
        refusedPacks += 1;
        return res.writeHead(404).end();
      }
      if (peerOnly) {
        if (secondSource && hold) return waiting.push(res);
        refusedPacks += 1;
        res.writeHead(404).end();
      }
      else if (retryDownload) {
        retryDownload = false;
        t.diagnostic("the returning computer received the deliberate 503 and can retry from a peer");
        res.writeHead(503).end();
      } else if (++downloads > 1 && hold) waiting.push(res);
      else res.end(pack);
    } else if (req.url === `/box-${bridgeVersion}.tar.gz` && bridgePack) {
      if (peerOnly) {
        refusedBridges += 1;
        res.writeHead(404).end();
      } else res.end(bridgePack);
    } else {
      res.writeHead(404).end();
    }
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  if (bridgeBeta) {
    const base = `http://127.0.0.1:${feed.address().port}`;
    const bridge = path.join(release, "bridge-boxes.json");
    const bridgeName = `box-${bridgeVersion}.tar.gz`;
    write(path.join(release, bridgeName), bridgePack);
    write(bridge, encode(envelope({ ...body, version: bridgeVersion,
      pack: { url: `${base}/${bridgeName}`, sha256: bridgeHash, size: bridgePack.length } }, key)));
    const archive = path.join(release, "fleet.tar.gz");
    write(archive, pack);
    const signer = fileURLToPath(new URL("../../scripts/sign-box.mjs", import.meta.url));
    const addresses = Object.values(targets).flatMap(triple => ["--target", triple, archive, `${base}/fleet.tar.gz`]);
    const signed = spawnSync(process.execPath, [signer, version, archive, `${base}/fleet.tar.gz`,
      path.join(packRoot, "box.json"), "--bridge", bridge, ...addresses], {
      env: { ...isolatedEnv(release), KUVO_BOX_SPREADS: "1",
        KUVO_BOX_SIGNING_KEY: key.privateKey.export({ type: "pkcs8", format: "pem" }) },
      encoding: "utf8", timeout: 15000,
    });
    assert.equal(signed.status, 0, signed.error?.message ?? signed.stderr);
    signedBridgeRelease = JSON.parse(signed.stdout);
  }
  const feedURL = `http://127.0.0.1:${feed.address().port}/boxes.json`;
  const env = computer => ({
    ...computer.env, KUVO_HOME: computer.home, KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url,
    // (With memberFeed the main's feed can't be reached: a port nothing listens on.)
    KUVO_TEST_RELEASE_FEED: memberFeed && computer === main ? "http://127.0.0.1:9/boxes.json" : feedURL,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEP_ROUND: "1",
    ...(memberFeed && { KUVO_TEST_MEMBER_FEED_WAIT: "0" }),
  });
  const legacy = peer => returningTypescript && peer === away;
  const versionBefore = peer => legacy(peer) && previousVersion ? previousVersion
    : peer === away && olderReceiver ? "0.8.0-beta.57" : "0.8.0-beta.1";
  const holders = aheadMember ? (secondSource ? [member, away] : [member]) : [];
  const initial = peer => holders.includes(peer) ? selected : `versions/${versionBefore(peer)}-000000000000/bin`;
  const shell = peer => shellKeepers || legacy(peer);
  function control(computer, ...args) {
    const result = shell(computer)
      ? spawnSync("/bin/sh", [path.join(computer.home, "bin/kuvo-start"), ...args], { cwd: computer.home, env: env(computer), encoding: "utf8", timeout: 15000 })
      : spawnSync(binary.file, ["keep", ...args], { cwd: computer.home, env: env(computer), encoding: "utf8", timeout: 15000 });
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
  }
  for (const peer of [main, member, away]) {
    const bin = initial(peer);
    if (shell(peer)) {
      const machineHome = path.join(peer.env.HOME, ".kuvo-code");
      fs.renameSync(peer.home, machineHome);
      peer.home = machineHome;
      const script = legacy(peer) && previousKeeper
        ? fs.readFileSync(previousKeeper, "utf8").replaceAll("@ENGINE@", body.engine) : starter;
      write(path.join(peer.home, bin, "kuvo-start"), script, { mode: 0o700 });
      write(path.join(peer.home, bin, "kuvo-setsid"), setsid, { mode: 0o700 });
      write(path.join(peer.home, bin, "box-version"), versionBefore(peer) + "\n");
      fs.mkdirSync(path.join(peer.home, bin, "opencode-plugins"));
      fs.symlinkSync(bin, path.join(peer.home, "bin"));
    }
    const engine = path.join(peer.home, "engine", body.engine, windows ? "opencode.exe" : "opencode");
    if (legacy(peer)) {
      write(path.join(peer.home, bin, "kuvo-link.js"), fs.readFileSync(typescript));
      fs.rmSync(path.join(peer.home, "run/engine.json"));
      // Let the shell keeper use Bun in place of the embedded runtime.
      const quote = word => "'" + word.replaceAll("'", "'\\''") + "'";
      let fixtureTrust = "";
      let fixtureEngine = "";
      if (bridgeBeta) {
        // The normal TS trial checks a live engine and agents bridge before confirming.
        // Run its own launcher and answer engine traffic through the bench engine.
        write(path.join(peer.home, "run/launch.env"), "TZ=UTC\n");
        const proxy = path.join(peer.home, "engine-fixture.cjs");
        write(proxy, `const http = require("node:http");
const port = Number(process.argv[process.argv.indexOf("--port") + 1]);
http.createServer((request, response) => {
  if (request.method === "GET" && request.url.split("?")[0] === "/api/debug/location") {
    response.writeHead(200, { "content-type":"application/json" }).end('{"data":[]}');
    return;
  }
  const forward = http.request({ host:"127.0.0.1", port:${peer.engine.record.port}, path:request.url,
    method:request.method, headers:request.headers }, reply => {
    response.writeHead(reply.statusCode, reply.headers);
    reply.pipe(response);
  });
  forward.on("error", () => response.destroy());
  response.on("close", () => forward.destroy());
  request.pipe(forward);
}).listen(port, "127.0.0.1", () => console.log("server listening"));\n`);
        fixtureEngine = `if [ "$1" = serve ]; then exec ${quote(process.execPath)} ${quote(proxy)} "$0" "$@"; fi\n`;
      }
      if (previousKeeper) {
        // This resident predates the fixture-key environment switch. Keep the bundled
        // program unchanged, and substitute only the public trust anchor it decodes.
        const preload = path.join(peer.env.HOME, "fixture-release-key.mjs");
        write(preload, `import { Buffer } from "node:buffer";
const from = Buffer.from;
Buffer.from = function (value, encoding, ...args) {
  const release = value === "iLSFoygG8wg+r2yj+/qnoMHpZIhPKRNLlf9vpEKmx0A=" && encoding === "base64";
  return from.call(this, release ? process.env.KUVO_TEST_RELEASE_KEY : value, encoding, ...args);
};\n`);
        // The resident starts another Bun process to verify and stage the pack.
        fixtureTrust = `export BUN_OPTIONS=${quote(`--preload=${preload}`)}\n`;
      }
      write(engine, `#!/bin/sh\n[ "$1" != --version ] || exit 0\n${fixtureEngine}${fixtureTrust}exec ${quote(typescriptRuntime())} "$@"\n`, { mode: 0o700 });
      continue;
    }
    if (holders.includes(peer)) {
      const folder = path.join(peer.home, bin, "..");
      fs.cpSync(packRoot, folder, { recursive: true });
      write(path.join(folder, "boxes.json"), encode(signedTarget()));
      write(path.join(folder, "pack"), pack);
    } else {
      write(path.join(peer.home, bin, program), peer === away && olderReceiver
        ? fs.readFileSync(olderReceiver) : executable, { mode: 0o700 });
      write(path.join(peer.home, bin, "..", "box.json"), encode({
        kuvo: "box/1", version: versionBefore(peer), launch: "rust", engine: body.engine,
      }));
    }
    write(path.join(peer.home, "run/engine.json"), encode({ ...peer.engine.record, version: body.engine }));
    if (windows) write(engine, fs.readFileSync(process.execPath));
    else write(engine, '#!/bin/sh\n[ "$1" = --version ]\n', { mode: 0o700 });
    if (!shell(peer)) control(peer, "select", bin);
  }
  const now = Date.now();
  const launchers = shellKeepers && process.platform === "darwin" ? [
    ["older-mac", Buffer.alloc(0)],
    ["launchers.json", encode({ "an older Mac": now - 26 * 86_400_000, "mac-old": now })],
  ] : [];
  for (const [file, data] of launchers) write(path.join(main.home, "run", file), data);
  const keepers = new Map();
  function start(peer) {
    const keeper = shell(peer)
      ? launch("/bin/sh", [path.join(peer.home, "bin/kuvo-start"), "keep"], env(peer), peer.home)
      : launch(binary.file, ["keep"], env(peer), peer.home);
    keepers.set(peer, keeper);
  }
  const active = peer => shell(peer)
    ? fs.readlinkSync(path.join(peer.home, "bin"))
    : fs.readFileSync(path.join(peer.home, "active-release"), "utf8");
  const checkRows = failover || (shellKeepers && !stageDeadline);
  const computers = async peer => {
    try {
      const resident = readJSON(path.join(peer.home, "run/serve.json"));
      const answer = await request(resident, "GET", "kuvo/computers");
      const rows = Object.fromEntries(answer.json.computers.map(row => [row.name, row.fleetUpdate]));
      return { rows, summary: answer.json.fleetUpdate, setupUpdate: answer.json.setupUpdate };
    } catch { return { rows: {} }; }
  };
  const startOnline = () => {
    start(main);
    start(member);
  };
  const checkPullProgress = async () => {
    const addressOf = peer => relayAddress(Buffer.from(readJSON(path.join(peer.home, "run/link.json")).secret, "base64url"));
    const partSize = 30_000;
    const packets = new Map(holders.map(peer => [peer, []]));
    const stopHolding = holders.map(peer => relay.intercept(addressOf(peer), addressOf(main), packet => {
      if (packet.payload.length <= partSize) return false;
      packets.get(peer).push(packet);
      return true;
    }));
    const replied = peer => packets.get(peer).length >= 8;
    let transfer;
    const expectFill = async count => {
      const fill = count / Math.ceil(pack.length / partSize);
      let last;
      const rows = await until(async () => {
        const local = (await computers(main)).rows.Studio;
        const peer = (await computers(member)).rows.Studio;
        last = [local, peer];
        return local?.fill === fill && peer?.fill === fill && [local, peer];
      }, () => `both computers must report ${count} accepted release parts, last rows ${JSON.stringify(last)}`);
      for (const row of rows) {
        assert.deepEqual([row.state, row.target, row.targetSha256], ["getting-ready", version, hash]);
        assert.deepEqual(row.line, { words: `Getting ready · ${Math.floor(fill * 100)}%`, brief: `Getting ready · ${Math.floor(fill * 100)}%`, tone: "working", phase: "getting-ready", fill });
      }
    };
    try {
      if (secondSource) start(away);
      startOnline();
      if (secondSource) {
        const seen = path.join(main.home, "run/peer-agents.json");
        await until(() => waiting.length && fs.existsSync(seen) &&
          Object.values(readJSON(seen)).filter(entry => entry.computer?.installedSha256 === hash).length === holders.length,
        "the main must hear that both members hold the signed pack before the feed fails", firstPreparationMs);
        hold = false;
        for (const response of waiting) {
          refusedPacks += 1;
          response.writeHead(404).end();
        }
      }
      transfer = await until(() => holders.find(replied), "the relay must hold signed release parts", firstPreparationMs);
      const held = packets.get(transfer);
      await expectFill(0);
      const received = held.splice(0, 4);
      for (const packet of received) relay.replay(packet);
      await expectFill(4);
      for (const packet of received) relay.replay(packet);
      relay.replay(held.shift());
      await expectFill(5);

      if (secondSource) {
        const alternate = holders.find(peer => peer !== transfer);
        const waitingSince = performance.now();
        await until(() => replied(alternate), "the second member must take over the incomplete transfer", peerTransferMs);
        t.diagnostic(`second holder answered after ${Math.round(performance.now() - waitingSince)} ms`);
        transfer = alternate;
        const second = packets.get(transfer);
        const recipient = readJSON(path.join(main.home, "run/serve.json"));
        // Two route requests guarantee the fleet worker completed a row update
        // after the alternate holder's manifest was accepted.
        for (let check = 0; check < 2; check += 1) {
          const reply = await request(recipient, "POST", "kuvo/update/retry", { target: version, targetSha256: digest("other pack") });
          assert.equal(reply.status, 409, reply.text);
        }
        await expectFill(5);
        for (const packet of second.splice(0, 6)) relay.replay(packet);
        await expectFill(6);
      }
    } finally {
      for (const stop of stopHolding) stop();
      if (transfer) for (const packet of packets.get(transfer)) relay.replay(packet);
    }
  };
  const staged = peer => fs.existsSync(path.join(peer.home, "run/fleet-ready.json"));
  const confirmed = peer => active(peer) === selected && !fs.existsSync(path.join(peer.home, "run/previous"));
  const shellOutcome = async peer => {
    if (!shellKeepers) return;
    const status = await until(async () => {
      try {
        const resident = readJSON(path.join(peer.home, "run/serve.json"));
        const answer = await request(resident, "GET", "kuvo/update");
        return answer.json?.last?.result === "updated" && answer.json.last;
      } catch { return false; }
    }, "the shell keeper must settle the actual confirmed release", keeperTrialMs);
    assert.deepEqual(status, { at: status.at, result: "updated", from: versionBefore(peer), to: version });
    assert.equal(readJSON(path.join(peer.home, "run/update.json")).shellTrial, undefined);
  };
  const diagnose = () => [...keepers.keys()].map(peer => {
    return ["serve.log", "engine.log", "agents.log", "update-start.log", "update.log", "update.json", "repair.log", "fleet-ready.json", "fleet-stage-clock.json", "peer-reach.json", "setup-relay-lease.json"].map(name => {
      const log = path.join(peer.home, "run", name);
      return fs.existsSync(log) ? `${peer.home} ${name}\n${fs.readFileSync(log, "utf8")}` : "";
    }).join("\n") + keepers.get(peer).log();
  }).join("\n");
  const turnId = "feeda1234567";
  const sessionId = "ses_update_turn";
  const holder = path.join(member.home, "run/agents", `kuvo-hold-${turnId}.js`);
  write(holder, "process.stdin.pipe(process.stdout)\n");
  const turn = launch(process.execPath, [holder, "release-fixture", turnId, "raw"], env(member), member.home, "pipe");
  const reply = async text => {
    const answer = once(turn.child.stdout, "data");
    turn.child.stdin.write(text + "\n");
    const [chunk] = await answer;
    assert.equal(chunk.toString(), text + "\n");
  };
  const held = path.join(member.home, "run/agents/hold", `${turnId}.json`);
  // (The Rust box has no engine turn to see: the turn is a coding agent's, whose holder answers
  // above, and the resident keeps its record.)
  const runningTurn = () => !boxBinary().typescript
    ? until(() => fs.existsSync(held), "the resident must keep the coding agent's held turn")
    : until(async () => {
      try {
        const resident = readJSON(path.join(member.home, "run/serve.json"));
        const answer = await request(resident, "GET", "api/session/active");
        return answer.status === 200 && answer.json?.data?.[sessionId]?.type === "busy";
      } catch { return false; }
    }, "the resident must still see the stand-in engine's running turn");
  if (shellKeepers) member.engine.running.add(sessionId);
  write(path.join(member.home, "run/agents/hold", `${turnId}.json`), encode({
    proto: "hold/1", holder: "release-fixture", id: turnId, kind: "codex", pid: turn.child.pid, fixture: true,
  }));
  try {
    const began = performance.now();
    if (aheadMember) assert.equal(active(main), initial(main));
    if (pullProgress) await checkPullProgress();
    else startOnline();
    if (memberFeed) {
      await until(() => confirmed(main) && confirmed(member), diagnose, releaseReturnMs + firstPreparationMs);
      t.diagnostic(`fetched by the member, switched on both: ${Math.round(performance.now() - began)} ms`);
      assert.equal(memberFetches > 1 && refusedPacks > 0, true, "the member fetched the pack; the main took it from the member");
      assert.equal(active(away), initial(away), "the computer that's away catches up later");
      return;
    }
    if (aheadMember) {
      await until(() => confirmed(main), diagnose, releaseReturnMs);
      t.diagnostic(`Retained pack transfer and keeper confirmation: ${Math.round(performance.now() - began)} ms`);
      assert.equal(active(member), selected);
      assert.equal(active(away), initial(away));
      assert.ok(refusedPacks > 0, "the main must get the pack from its member after the download fails");
      await until(async () => {
        try {
          const record = readJSON(path.join(main.home, "run/serve.json"));
          const answer = await request(record, "GET", "kuvo/update");
          return answer.status === 200 && answer.json.version === version;
        } catch { return false; }
      }, diagnose, 15000);
      return;
    }
    await until(() => waiting.length && (staged(main) || staged(member)), diagnose, firstPreparationMs);
    assert.equal(readJSON(path.join(main.home, "run/update.json")).latest, version);
    assert.equal(active(main), initial(main));
    assert.equal(active(member), initial(member));
    assert.equal(active(away), initial(away));
    t.diagnostic(`first preparation in ${Math.round(performance.now() - began)} ms`);
    if (checkRows) {
      const { pair: [preparing, ready], summary, setupUpdate } = await until(async () => {
        const { rows, summary, setupUpdate } = await computers(main);
        const pair = [rows.Studio, rows.Lab].sort((a, b) => (a?.state ?? "").localeCompare(b?.state ?? ""));
        return pair[0]?.state === "getting-ready" && pair[1]?.state === "ready"
          && rows.Away?.state === "off" && { pair, summary, setupUpdate };
      }, "the computers list must show one ready computer and one still preparing");
      for (const row of [preparing, ready]) {
        assert.deepEqual([row.current, row.target, row.targetSha256, row.canRetry],
          ["0.8.0-beta.1", version, hash, false]);
      }
      assert.deepEqual(preparing.line, { words: "Getting ready…", tone: "working", phase: "getting-ready", brief: "Getting ready…" });
      assert.deepEqual(ready.line, { words: `Ready for ${version}`, tone: "done", phase: "ready", brief: "Ready" });
      assert.deepEqual([summary.shown, summary.phase, summary.done, summary.updating, summary.behind,
        summary.title, summary.detail],
        [true, "getting-ready", 1, 1, 1, `Getting ${version} ready · 1 of 3`, "Your computers stay on beta.1 meanwhile."]);
      const prepared = staged(main) ? main : member;
      const watching = prepared === main ? member : main;
      const seen = path.join(watching.home, "run/peer-agents.json");
      const facts = await until(() => {
        if (!fs.existsSync(seen)) return;
        return Object.values(readJSON(seen)).find(entry => entry.computer?.staged?.sha256 === hash)?.computer;
      }, "the other computer must receive the prepared release announcement");
      assert.deepEqual(facts.staged, { version, sha256: hash });
      assert.equal(facts.kuvo, versionBefore(prepared));
      assert.equal(facts.runningManifest, undefined);
      assert.deepEqual(JSON.parse(facts.releaseManifest), signedTarget());
      const retained = path.join(prepared.home, selected, "..");
      assert.deepEqual(readJSON(path.join(retained, "boxes.json")), signedTarget());
      assert.equal(digest(fs.readFileSync(path.join(retained, "pack"))), hash);
      if (shellKeepers) {
        const requested = await request(readJSON(path.join(member.home, "run/serve.json")), "POST", "kuvo/update", {now:true});
        assert.equal(requested.status, 202, requested.text);
        assert.match(requested.json.message, /update all your computers/i);
        const onMain = await request(readJSON(path.join(main.home, "run/serve.json")), "POST", "kuvo/update", {now:true});
        assert.equal(onMain.status, 202, onMain.text);
        assert.match(onMain.json.message, /update all your computers/i);
        await until(() => !fs.existsSync(path.join(member.home, "run/fleet-check.json")), "the main accepts the member's update request");
        assert.equal(active(main), initial(main), "Update All must not bypass the preparation barrier");
      }
      assert.equal(setupUpdate.state, "updating");
      assert.equal(setupUpdate.reason, summary.detail);
      assert.equal(setupUpdate.behindReasons[setupUpdate.behind.find(row => row.name === "Away").key], "Updates when it’s back.");
    }

    await reply("turn before release switch");
    if (shellKeepers) await runningTurn();
    if (stageDeadline) {
      // Age only the keeper's saved preparation clock. The relay and the
      // live member keep running on their normal clocks during this check.
      const clock = path.join(main.home, "run/fleet-stage-clock.json");
      await until(() => fs.existsSync(clock) && staged(main), diagnose, 15000);
      const first = readJSON(clock);
      const draft = clock + ".fixture";
      write(draft, encode({ ...first, at: first.at - 300_000 }));
      fs.renameSync(draft, clock);
      await until(() => confirmed(main), diagnose, 75000);
      assert.equal(active(member), initial(member));
      assert.equal(staged(member), false);
      t.diagnostic("main confirmed while the member was still waiting for its download");
    }
    let leader = main;
    if (failover) {
      holdChecks = true;
      control(main, "off");
      await keepers.get(main).exited;
      assert.equal(active(main), initial(main));
      const offset = 130_000;
      for (const peer of [member, away]) write(path.join(peer.home, "run/test-setup-clock.json"), encode({ offset }));
      leases.advance(offset);
      await until(async () => {
        const lease = leases.leaseFor(setup.json.setup);
        if (!lease || lease.holder === setup.json.you.key) return false;
        try {
          const resident = readJSON(path.join(member.home, "run/serve.json"));
          const now = await request(resident, "GET", "kuvo/setup");
          return now.json?.you?.role === "primary" && lease.holder === now.json.you.key;
        } catch { return false; }
      },
        "the remaining online computer must claim the lease", leaseElectionMs);
      leader = member;
      t.diagnostic(`a new main claimed the lease ${Math.round(performance.now() - began)} ms after the first boot`);
    }

    hold = false;
    const released = performance.now();
    for (const res of waiting) res.end(pack);
    await until(() => confirmed(leader), diagnose, shellKeepers ? releaseReturnMs : failover ? keeperTrialMs : 75000);
    if (failover) assert.ok(heldChecks > 0, `the new main checks the feed without waiting to activate\n${diagnose()}`);
    if (!stageDeadline) t.diagnostic(`main confirmed ${Math.round(performance.now() - released)} ms after member download resumed`);
    await until(() => confirmed(member), diagnose, shellKeepers ? releaseReturnMs : 75000);
    await shellOutcome(leader);
    await shellOutcome(member);
    await reply("same turn after release switch");
    if (shellKeepers) await runningTurn();
    if (launchers.length) {
      const resident = readJSON(path.join(main.home, "run/serve.json"));
      const reply = await request(resident, "GET", "kuvo/update");
      assert.equal(reply.status, 200, reply.text);
      assert.deepEqual([reply.json.version, reply.json.blocked], [version, null]);
      for (const [file, data] of launchers) {
        assert.deepEqual(fs.readFileSync(path.join(main.home, "run", file)), data);
      }
    }
    assert.equal(active(away), initial(away));
    if (checkRows) {
      const { Lab: current, Away: offline } = await until(async () => {
        const { rows } = await computers(leader);
        return rows.Lab?.state === "up-to-date" && rows.Away?.state === "off" && rows;
      }, "after confirmation the computers list must show the updated and offline computers");
      assert.deepEqual([current.current, current.currentSha256, current.target, current.targetSha256],
        [version, hash, version, hash]);
      assert.deepEqual(current.line, { words: `${version} · Up to date`, tone: "done", phase: "done", brief: "Up to date" });
      assert.deepEqual(offline.line, { words: "Can’t be reached: updates when it’s back", tone: "off", phase: "off", brief: "Can’t be reached" });
      if (!failover) {
        const waiting = await until(async () => {
          const { summary } = await computers(leader);
          return summary?.phase === "waiting" && summary;
        }, "the summary must count the updated and offline computers");
        assert.deepEqual([waiting.shown, waiting.title, waiting.detail],
          [true, `${version} · 2 of 3 up to date`, "Away updates when it’s back."]);
        assert.deepEqual(waiting.waiting.computers, ["Away"]);
        assert.equal(waiting.waiting.still - waiting.waiting.since, 60_000);
      }
    }
    t.diagnostic(`online member confirmed ${Math.round(performance.now() - released)} ms after its download resumed`);

    if (mainAway) {
      // The main goes away, and only then does the computer that was off come back: it waits for
      // the main, quietly, though the member it hears runs the new release.
      control(main, "off");
      await keepers.get(main).exited;
      keepers.delete(main);
      const attempts = downloads + refusedPacks + refusedBridges;
      start(away);
      const heard = path.join(away.home, "run/peer-agents.json");
      await until(() => fs.existsSync(heard) && Object.values(readJSON(heard)).some(entry => entry.computer?.kuvo === version),
        () => `the returning computer must hear the updated member\n${diagnose()}`, 60000);
      const unwelcome = /can.t|couldn.t|fail|error/i;
      const quiet = async () => {
        assert.equal(active(away), initial(away));
        assert.equal(downloads + refusedPacks + refusedBridges, attempts, "it asks nobody but its main for the release");
        assert.equal(fs.existsSync(path.join(away.home, "run/fleet-cannot.json")), false);
        assert.equal(fs.existsSync(path.join(away.home, "run/fleet-ready.json")), false);
        const update = await request(readJSON(path.join(away.home, "run/serve.json")), "GET", "kuvo/update");
        assert.equal(update.status, 200, update.text);
        // (Nothing it tried: no update under way and no outcome. The fixture's homes aren't in an
        // account's own folder, which `blocked` says on every computer here.)
        assert.deepEqual([update.json.updating, update.json.last], [null, null], update.text);
        for (const [peer, name] of [[away, "Away"], [member, "Away"], [away, "Lab"]]) {
          const { rows, summary } = await computers(peer);
          const row = rows[name];
          if (row) {
            assert.notEqual(row.state, "off", JSON.stringify(row));
            assert.doesNotMatch(row.line?.words ?? "", unwelcome, JSON.stringify(row));
            assert.ok(!["warning", "blocked"].includes(row.line?.tone), JSON.stringify(row));
          }
          for (const words of [summary?.title, summary?.detail]) assert.doesNotMatch(words ?? "", unwelcome, JSON.stringify(summary));
        }
      };
      // (Several of its update rounds, well inside the main's lease, so the member never takes over.)
      for (let round = 0; round < 8; round += 1) {
        await quiet();
        await new Promise(resolve => setTimeout(resolve, 1000));
      }
      const seen = (await computers(member)).rows.Away;
      assert.ok(seen, "the member lists the returning computer's update");
      t.diagnostic(`the returning computer waited quietly while its main was away; its row on Lab: ${seen.line?.words}`);
    }
    const returned = performance.now();
    // The one that was away comes back: the computer, or with mainAway its main.
    const comeBack = () => {
      if (!mainAway) return start(away);
      fs.rmSync(path.join(main.home, "run/off"));
      start(main);
    };
    retryDownload = Boolean(shellKeepers);
    peerOnly = Boolean(failover || returningTypescript);
    // The returning computer has its last complete directory, but the relay lost
    // unsolicited version announcements around the switch. Normal authenticated
    // mail still passes. Lose the initial burst and a normal activity heartbeat,
    // then restore all delivery and require automatic release discovery.
    let staleFacts;
    if (staleReleaseFacts) {
      const { openOneWay, readFrame, Frame } = await referenceMailCodec(t);
      const link = peer => readJSON(path.join(peer.home, "run/link.json"));
      const local = link(away), owner = link(main);
      const address = identity => relayAddress(Buffer.from(identity.secret, "base64url"));
      const message = (packet, from, to) => {
        const frame = readFrame(packet.payload);
        if (frame?.kind !== Frame.mail) return {};
        return JSON.parse(openOneWay(frame.body, Buffer.from(to.key, "base64url"),
          Buffer.from(linkPublic(from.key), "base64url")).payload);
      };
      const ownerKey = linkPublic(owner.key);
      const kept = path.join(away.home, "run/peer-agents.json");
      const oldAt = Date.now() - 60 * 60_000;
      const copies = Object.fromEntries([main, member].map(peer => [linkPublic(link(peer).key), {
        at: oldAt, heard: oldAt, list: [], computer: { kuvo: versionBefore(peer), releaseTarget: target },
      }]));
      write(kept, encode(copies));
      staleFacts = { dropping: true, dropped: 0, oldAt, kept, ownerKey, activity: new Set() };
      for (const peer of [main, member]) {
        const from = link(peer);
        t.after(relay.intercept(address(from), address(local), packet => {
          const value = message(packet, from, local);
          if (peer === main && Number.isFinite(value.activity?.at)) staleFacts.activity.add(value.activity.at);
          if (value.agents?.computer?.kuvo === version && staleFacts.dropping) {
            staleFacts.dropped++;
            return true;
          }
          return false;
        }));
      }
    }
    const bridgeBin = bridgeBeta ? `versions/${bridgeVersion}-${bridgeHash.slice(0, 12)}/bin` : undefined;
    const placement = () => runsOn(readJSON(path.join(leader.home, "run/serve.json")));
    if (bridgeBin) {
      const source = path.join(leader.home, "run/peer-agents.json");
      const to = readJSON(path.join(away.home, "run/link.json"));
      const targetAddress = relayAddress(Buffer.from(to.secret, "base64url"));
      // (With its main away, the member lists it.)
      const resident = readJSON(path.join((mainAway ? member : leader).home, "run/serve.json"));
      const roster = await request(resident, "GET", "kuvo/computers");
      const awayKey = roster.json?.computers?.find(row => row.name === "Away")?.key;
      assert.ok(awayKey, "the Rust main should know the returning computer");
      const held = { bridge: [], rust: [] };
      const holding = { bridge: true, rust: true };
      const stopHolding = [main, member].map(peer => {
        const link = readJSON(path.join(peer.home, "run/link.json"));
        const from = relayAddress(Buffer.from(link.secret, "base64url"));
        return relay.intercept(from, targetAddress, packet => {
          if (packet.payload.length <= 30_000) return false;
          const phase = active(away) === bridgeBin ? "rust" : "bridge";
          if (!holding[phase]) return false;
          held[phase].push(packet);
          return true;
        });
      });
      const release = phase => {
        holding[phase] = false;
        for (const packet of held[phase].splice(0)) relay.replay(packet);
      };
      try {
        comeBack();
        for (const [phase, prior] of [["bridge", previousVersion], ["rust", bridgeVersion]]) {
          await until(() => held[phase].length > 0 && readJSON(source)[awayKey]?.computer?.kuvo === prior,
            () => `the returning beta must ask for its ${phase} release at ${prior}\n${diagnose()}`, peerTransferMs);
          const { computers } = await placement();
          assert.ok(computers.some(row => row.here), "the Rust main should be available for work");
          assert.equal(computers.some(row => row.computer.name === "Away" && !row.away), false,
            `the returning beta must stay out of work placement at ${prior}`);
          release(phase);
          if (phase === "bridge") {
            await until(() => active(away) === bridgeBin && !fs.existsSync(path.join(away.home, "run/previous")), diagnose, releaseReturnMs);
            assert.ok(refusedBridges > 0, "the old beta must have reached a peer for its bridge pack");
            t.diagnostic(`returning ${previousVersion} confirmed the bridge in ${Math.round(performance.now() - returned)} ms`);
          }
        }
      } finally {
        for (const stop of stopHolding) stop();
        release("bridge");
        release("rust");
      }
    } else {
      comeBack();
    }
    if (staleFacts) {
      const reaches = async (computer, name) => {
        try {
          const answer = await request(readJSON(path.join(computer.home, "run/serve.json")), "GET", "kuvo/computers");
          return answer.json.computers.find(row => row.name === name)?.reach === "connected";
        } catch { return false; }
      };
      await until(async () => {
        const said = readJSON(staleFacts.kept)[staleFacts.ownerKey];
        return said?.heard > staleFacts.oldAt && said.at === staleFacts.oldAt
          && said.computer.kuvo === versionBefore(main) && staleFacts.dropped > 0
          && Math.max(...staleFacts.activity) - Math.min(...staleFacts.activity) >= 30_000
          && await reaches(away, "Studio") && await reaches(main, "Away");
      }, "ordinary mail must make both computers connected without refreshing the old version facts", 150000);
      assert.equal(active(away), initial(away));
      assert.equal(fs.existsSync(path.join(away.home, "run/fleet-ready.json")), false);
      await until(async () => {
        const { setupUpdate } = await computers(main);
        const behind = setupUpdate?.behind.find(row => row.name === "Away");
        return behind && setupUpdate.behindReasons[behind.key] === "Catching up to the new version.";
      }, "the setup says that the connected older computer is catching up");
      staleFacts.dropping = false;
      await until(() => {
        const said = readJSON(staleFacts.kept)[staleFacts.ownerKey]?.computer;
        return said?.kuvo === version && said.installedSha256 === hash;
      }, "the connected computer must hear the main's signed release again without a user action", 90000);
    }
    const refused = () => {
      const cannot = path.join(away.home, "run/fleet-cannot.json");
      return fs.existsSync(cannot) ? readJSON(cannot) : undefined;
    };
    if (expectRefusal) {
      const failure = await until(() => {
        const failure = refused();
        return failure?.version === version && failure;
      }, diagnose, releaseReturnMs);
      assert.equal(failure.reason, "The new link doesn't work with it here.");
      assert.equal(active(away), initial(away));
      assert.ok(refusedPacks > 0);
      t.diagnostic(`returning ${previousVersion} refused the release in ${Math.round(performance.now() - returned)} ms`);
      return;
    }
    const rustBegan = performance.now();
    // A failed direct download can fall back to a full checked peer transfer before
    // the keeper judges the new resident, including when the returning shell retries.
    // The retained-pack timeout is the real fleet transfer and keeper budget.
    // A debug-size binary takes longer to cross the old beta's 30 KB windows
    // than the earlier two-minute shortcut allowed.
    const returnMs = failover || returningTypescript || shellKeepers ? releaseReturnMs : 65000;
    await until(() => {
      const failure = (failover || bridgeBeta) && refused();
      if (failure?.version === version) {
        const announcements = path.join(away.home, "run/peer-agents.json");
        const peers = fs.existsSync(announcements) ? Object.values(readJSON(announcements)).map(({ computer, heard }) => ({ computer, heard })) : [];
        throw new Error(`${failure.reason}\nReturning peer facts: ${JSON.stringify(peers)}\n${diagnose()}`);
      }
      return confirmed(away);
    }, diagnose, returnMs);
    await until(async () => {
      try {
        const resident = readJSON(path.join(away.home, "run/serve.json"));
        return (await request(resident, "GET", "kuvo/info")).status === 200;
      } catch {
        return false;
      }
    }, diagnose);
    if (checkRows && !failover) {
      const finished = await until(async () => {
        const { summary } = await computers(leader);
        return summary?.phase === "done" && summary;
      }, "the summary must settle after the last computer returns");
      assert.deepEqual([finished.shown, finished.done, finished.behind, finished.title],
        [true, 3, 0, `All 3 on ${version}`]);
    }
    assert.equal(retryDownload, false);
    if (peerOnly) assert.ok(refusedPacks > 0);
    if (returningTypescript) {
      const copy = path.join(away.home, "backups/before-rust");
      assert.equal(fs.readlinkSync(path.join(copy, "bin")), bridgeBin ?? initial(away));
      assert.equal(fs.readFileSync(path.join(copy, "bin/box-version"), "utf8"), (bridgeBin ? bridgeVersion : versionBefore(away)) + "\n");
      assert.equal(readJSON(path.join(away.home, selected, "..", "box.json")).launch, "rust");
    }
    if (bridgeBin) t.diagnostic(`the bridge then confirmed Rust in ${Math.round(performance.now() - rustBegan)} ms`);
    if (bridgeBin) {
      await until(async () => (await placement()).computers.some(row => row.computer.name === "Away" && !row.away),
        "the returning computer must be available for work after confirming Rust");
    }
    await shellOutcome(away);
    t.diagnostic(`returning computer confirmed in ${Math.round(performance.now() - returned)} ms`);
  } finally {
    feed.close();
    feed.closeAllConnections();
    await turn.stop();
    const stopped = await Promise.allSettled([...keepers].map(async ([peer, child]) => {
      try {
        control(peer, "off");
        await until(() => child.child.exitCode !== null || child.child.signalCode !== null, diagnose, 15000);
      } finally {
        await child.stop();
      }
    }));
    for (const result of stopped) if (result.status === "rejected") throw result.reason;
  }
}

function seedReleasedMachine(root, tag, fixture) {
  const account = path.join(root, `${tag}-released-machine`);
  const machineTools = path.join(account, "tools");
  const home = path.join(account, ".kuvo-code");
  fs.cpSync(path.join(fixture, "machine"), home, { recursive: true });
  fs.mkdirSync(path.join(account, "tmp"), { recursive: true });
  write(path.join(machineTools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const identity = "5a".repeat(16);
  write(path.join(home, "machine-id"), identity + "\n");
  const link = path.join(home, "run/link.json");
  const before = readJSON(link);
  // It was disconnected while the new release was installed on the Mac.
  write(link, encode({ ...before, relay: "ws://127.0.0.1:1" }));
  write(path.join(home, "workspace/notes"), "work kept on the released machine");
  const legacyBin = path.join(home, "bin/kuvo-start");
  write(legacyBin, "#!/bin/sh\nexit 77\n", { mode: 0o700 });
  if (tag !== "v0.7.2") write(path.join(home, "bin/box-version"), tag.slice(1) + "\n");
  return { account, machineTools, home, identity, link, before, legacyBin };
}

async function checkReleasedMachine(t, { root, tag, fixture, environment, install, installedRelease }) {
  const { account, machineTools, home, identity, link, before, legacyBin } = seedReleasedMachine(root, tag, fixture);
  const updateMachine = value => install("released-machine", account, machineTools, ["--identity", value]);
  const wrong = updateMachine("bb".repeat(16));
  assert.equal(wrong.status, 1, wrong.stdout + wrong.stderr);
  assert.match(JSON.parse(wrong.stdout).message, /saved installation/);
  assert.equal(fs.existsSync(path.join(home, "folder-version.json")), false);
  const active = launch("/bin/sleep", ["30"], environment, home);
  const priorPid = path.join(home, "run/link.pid");
  try {
    write(priorPid, String(active.child.pid));
    const busy = updateMachine(identity);
    assert.equal(busy.status, 4, busy.stdout + busy.stderr);
    assert.equal(JSON.parse(busy.stdout).result, "waits");
    assert.equal(active.child.exitCode, null);
    assert.equal(fs.existsSync(path.join(home, "folder-version.json")), false);
  } finally {
    await active.stop();
    fs.rmSync(priorPid, { force: true });
  }
  write(path.join(home, "run/engine.json"), encode({ pid: active.child.pid, version: "2.0.32" }));
  const readyAt = performance.now();
  try {
    const upgraded = updateMachine(identity);
    assert.equal(upgraded.status, 0, upgraded.error?.message ?? upgraded.stdout + upgraded.stderr);
    assert.deepEqual(JSON.parse(upgraded.stdout), { result: "done", started: true });
    installedRelease(home);
    const ready = await until(() => {
      try { return readJSON(path.join(home, "run/serve.json")); } catch { return undefined; }
    }, "the released machine must start the new keeper", 15000);
    const info = await request(ready, "GET", "kuvo/info");
    assert.equal(info.status, 200, info.text);
    assert.equal(readJSON(path.join(home, "folder-version.json")).version, 23);
    const after = readJSON(link);
    assert.equal(after.key, before.key);
    assert.equal(after.secret, before.secret);
    assert.equal(fs.readFileSync(path.join(home, "workspace/notes"), "utf8"), "work kept on the released machine");
    t.diagnostic(`released ${tag} machine applied its signed installer and answered in ${Math.round(performance.now() - readyAt)} ms`);
  } finally {
    if (fs.lstatSync(path.join(home, "bin")).isSymbolicLink()) {
      const stopped = spawnSync("/bin/sh", [legacyBin, "off"], {
        cwd: home, env: { ...environment, HOME: account, TMPDIR: path.join(account, "tmp") },
        encoding: "utf8", timeout: 15000,
      });
      assert.equal(stopped.status, 0, stopped.error?.message ?? stopped.stdout + stopped.stderr);
    }
  }
}


async function freshLinuxInstaller(t, binary, beforeStart = "") {
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const key = keypair();
  const { media, version, pack, feed } = await linuxInstallMedia(t, binary, root, key,
    `export KUVO_TEST_RELAY=ws://127.0.0.1:1\n${beforeStart}`);
  const home = path.join(env.HOME, ".kuvo-code");
  const tools = path.join(env.HOME, "tools");
  const cron = path.join(tools, "table");
  const cronBefore = "30 7 * * * /bin/true\n";
  write(cron, cronBefore);
  write(path.join(tools, "crontab"), `#!/bin/sh
hold="$KUVO_TEST_UNINSTALL_TOOLS/hold-crontab"
if [ "$1" = -l ] && [ -f "$hold" ]; then
  printf '%s\\n' "$$" > "$hold.pid"
  exec /bin/sleep 300
fi
case "$1" in
  -l) cat "$KUVO_TEST_UNINSTALL_TOOLS/table" ;;
  -) cat >"$KUVO_TEST_UNINSTALL_TOOLS/table" ;;
  *) exit 1 ;;
esac
`, { mode: 0o700 });
  const fixtureEnv = { ...env, PATH: `${tools}${path.delimiter}${env.PATH}`, KUVO_TEST_UNINSTALL_TOOLS: tools,
    KUVO_TEST_RELEASE_KEY: key.key };
  const entry = path.join(media, "kuvo-install");
  const install = (verb, input, extra = {}) => spawnSync("/bin/sh", [entry, verb], {
    cwd: env.HOME, env: { ...fixtureEnv, ...extra }, encoding: "utf8", timeout: 90000, input,
  });
  const stop = () => {
    if (!fs.existsSync(path.join(home, "bin/kuvo-start"))) return;
    const stopped = spawnSync("/bin/sh", [path.join(home, "bin/kuvo-start"), "off"], {
      cwd: home, env: fixtureEnv, encoding: "utf8", timeout: 15000,
    });
    assert.equal(stopped.status, 0, stopped.stderr);
  };
  const begin = (verb, stdout, extra = {}) => launch("/bin/sh", [entry, verb], { ...fixtureEnv, ...extra }, env.HOME, stdout);
  return { env, home, cron, cronBefore, version, pack, media, key, install, begin, stop, feed };
}

function engineDownloadInstallerStatus(install, home, { archive, calls }) {
  assert.equal(fs.existsSync(home), false);
  const saved = fs.readFileSync(archive);
  const status = () => {
    const result = install("status");
    assert.equal(result.status, 0, result.error?.message ?? result.stdout + result.stderr);
    assert.equal(JSON.parse(result.stdout).verdict, "fresh");
    assert.equal(fs.existsSync(home), false);
    assert.equal(fs.existsSync(calls), false);
  };
  try {
    fs.appendFileSync(archive, "damaged");
    status();
    fs.unlinkSync(archive);
    status();
  } finally {
    fs.writeFileSync(archive, saved);
  }
}

test("Windows installer status checks signed media without downloading OpenCode or making a home", { timeout: 120000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "win32") return t.skip("Uses native Windows status.");
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const key = keypair();
  const media = path.join(root, "media");
  const home = path.join(env.HOME, ".kuvo-code");
  const feed = await engineFeed(t, media);
  const bytes = Buffer.from("checks the signed archive digest before fetching the engine");
  const pack = { url: "https://example.invalid/status.tar.gz", sha256: digest(bytes) };
  write(path.join(media, "status.tar.gz"), bytes);
  write(path.join(media, "boxes.json"), encode(envelope({
    kuvo: "box/1", version: "0.8.0", engine: "2.2.6", launch: "rust",
    pack, packs: { [target]: pack }, windows: { x86_64: feed.build },
  }, key)));
  const status = () => spawnSync(binary.file, ["install", "--status", "--root", ".kuvo-code", "--media", media], {
    cwd: env.HOME, env: { ...env, KUVO_HOME: home, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 90000,
  });
  engineDownloadInstallerStatus(status, home, feed);
  const answer = status();
  assert.equal(answer.status, 0, answer.error?.message ?? answer.stdout + answer.stderr);
  assert.equal(JSON.parse(answer.stdout).verdict, "fresh");
  assert.equal(fs.existsSync(home), false);
});

function damagedInstallerStatus(install, media, home) {
  for (const name of ["move.tar.gz", "boxes.json"]) {
    const file = path.join(media, name);
    const original = fs.statSync(file).size;
    try {
      fs.appendFileSync(file, "damaged");
      const status = install("status");
      assert.equal(status.status, 1, status.error?.message ?? status.stdout + status.stderr);
      assert.deepEqual(JSON.parse(status.stdout), {
        result: "failed", message: "This copy of Kuvo is damaged. Download it again, then try again.",
      });
      assert.equal(fs.existsSync(home), false);
    } finally {
      fs.truncateSync(file, original);
    }
  }
}

function fileEngineInstallerStatus(install, media, home, key) {
  const file = path.join(media, "boxes.json");
  const original = fs.readFileSync(file);
  const signed = JSON.parse(original);
  const manifest = JSON.parse(Buffer.from(signed.manifest, "base64"));
  const system = process.platform === "darwin" ? "darwin" : "linux";
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  manifest[system][arch].url = pathToFileURL(path.join(media, "engine.tar.gz")).href;
  try {
    write(file, encode(envelope(manifest, key)));
    const status = install("status");
    assert.equal(status.status, 0, status.error?.message ?? status.stdout + status.stderr);
    assert.equal(JSON.parse(status.stdout).verdict, "fresh");
    assert.equal(fs.existsSync(home), false);
  } finally {
    write(file, original);
  }
}

async function concurrentInstallStatus(start, home) {
  const children = Array.from({ length: 4 }, start);
  try {
    const replies = await Promise.all(children.map(async child => {
      let output = "";
      child.child.stdout.setEncoding("utf8");
      child.child.stdout.on("data", text => { output += text; });
      const exited = await child.exited;
      assert.equal(exited.code, 0, exited.error?.message ?? output + child.log());
      return JSON.parse(output);
    }));
    for (const reply of replies) {
      assert.deepEqual([reply.verdict, reply.verb], ["fresh", "new"]);
      assert.deepEqual(reply, replies[0]);
    }
    assert.equal(fs.existsSync(home), false);
  } finally {
    await Promise.all(children.map(child => child.stop()));
  }
}

test("Linux installer status distinguishes a machine launcher from an interrupted making", t => {
  if (process.platform !== "linux") return t.skip("Uses the Linux machine installer verdict.");
  const binary = boxBinary();
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, "bin/kuvo-start");
  const making = path.join(home, "updates/install/making");
  const link = path.join(home, "run/link.json");
  const key = path.join(home, "box/keys/k");
  const starterBody = "#!/bin/sh\nexit 0\n";
  const linkBody = JSON.stringify({ mac: "A".repeat(43), macs: ["A".repeat(43)], phones: [] });
  const command = ["install", "--status", "--root", ".kuvo-code"];
  const ask = (verdict, verb) => {
    const result = spawnSync(binary.typescript ? typescriptRuntime() : binary.file,
      binary.typescript ? ["--config=/dev/null", "--no-env-file", binary.file, ...command] : command,
      { cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stdout + result.stderr);
    const reply = JSON.parse(result.stdout);
    assert.deepEqual([reply.verdict, reply.verb], [verdict, verb]);
    return reply;
  };
  write(starter, starterBody, { mode: 0o700 });
  const machine = ask("machine", null);
  write(making, "1\n");
  const fresh = ask("fresh", "new");
  write(link, linkBody);
  write(key, "saved key");
  assert.deepEqual(ask("fresh", "new"), fresh);
  assert.deepEqual(machine.status, fresh.status);
  assert.deepEqual([starter, making, link, key].map(file => fs.readFileSync(file, "utf8")),
    [starterBody, "1\n", linkBody, "saved key"]);
  assert.equal(fs.existsSync(path.join(home, "active-release")), false);
  t.diagnostic(JSON.stringify({ machine, fresh }));
});

test("kuvo-install join installs a Linux computer from its Rust release, joins it with the code and keeps it running", { timeout: 180_000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const ask = main.connect(await main.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json.setup;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup), "the main must hold a relay lease");
  const { home, cron, cronBefore, version, pack, begin, stop, env } = await freshLinuxInstaller(t, binary,
    `export KUVO_TEST_RELAY=${relay.url}\n`);
  const side = onWsl ? windowsSide(process.env.WSL_DISTRO_NAME, home) : undefined;
  // Its keeper's own stop and (in WSL) its sign-in task, before the fixture's folders go: a WSL
  // resident runs under its task, so it waits for it.
  const cleanUp = async () => {
    const record = path.join(home, "run/serve.json");
    const resident = fs.existsSync(record) ? readJSON(record).pid : undefined;
    try { stop(); } finally { side?.remove(); }
    const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
    if (resident) await until(() => !alive(resident), "the joined computer's resident did not stop", 20_000);
  };
  try {
    const relayEnv = { KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, ...wslSession() };
    // (Run beside this test's relay, which answers in this process: never a blocking run.)
    const joining = begin("join", "pipe", relayEnv);
    let said = "";
    joining.child.stdout.setEncoding("utf8").on("data", text => { said += text; });
    joining.child.stdin.end(invite.json.code + "\n");
    const exited = await joining.exited;
    assert.equal(exited.code, 0, said + joining.log());
    const result = JSON.parse(said.trim().split("\n").at(-1));
    assert.deepEqual([result.result, result.started], ["done", true], said);
    // Installed as `new` installs, then joined before its keeper started: a member, kept running.
    assert.equal(fs.readlinkSync(path.join(home, "bin")), `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
    if (side) {
      assert.equal(fs.readFileSync(path.join(home, "run/wsl-task"), "utf8"), side.task + "\n");
    } else {
      assert.equal(fs.readFileSync(cron, "utf8"), cronBefore +
        '@reboot sh "$HOME/.kuvo-code/bin/kuvo-start" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n');
    }
    const member = await until(async () => {
      const file = path.join(home, "run/serve.json");
      if (!fs.existsSync(file)) return;
      const reply = await request(readJSON(file), "GET", "kuvo/setup").catch(() => null);
      return reply?.status === 200 && reply.json.you.role === "member" && reply.json;
    }, "the joined computer should answer as a member", 60_000);
    assert.equal(member.setup, setup);
    await until(async () => (await ask("GET", "kuvo/setup")).json.computers.length === 2,
      "the main should list the joined computer");
    assert.equal(fs.existsSync(path.join(env.HOME, ".kuvo-code", "updates", "install")), false);
  } finally {
    await cleanUp();
  }
});

test("signed Linux installer makes a fresh machine and keeps unrelated reboot jobs", { timeout: 120000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { env, home, cron, cronBefore, version, pack, media, key, install, begin, stop, feed } = await freshLinuxInstaller(t, binary);
  damagedInstallerStatus(install, media, home);
  fileEngineInstallerStatus(install, media, home, key);
  engineDownloadInstallerStatus(install, home, feed);
  await concurrentInstallStatus(() => begin("status", "pipe"), home);
  const status = install("status");
  assert.equal(status.status, 0, status.error?.message ?? status.stdout + status.stderr);
  const { verdict, verb } = JSON.parse(status.stdout);
  assert.deepEqual({ verdict, verb }, { verdict: "fresh", verb: "new" });
  assert.equal(fs.existsSync(home), false);
  const move = install("move");
  assert.equal(move.status, 1, move.error?.message ?? move.stdout + move.stderr);
  assert.equal(JSON.parse(move.stdout).message, "There's nothing to move on this computer: Kuvo is where it belongs already.");
  assert.equal(fs.existsSync(home), false);
  write(path.join(home, "workspace/old-work"), "keep earlier work");
  write(path.join(home, "desktop/identity"), "keep this desktop");
  try {
    const began = performance.now();
    const made = install("new");
    assert.equal(made.status, 0, made.error?.message ?? made.stdout + made.stderr);
    const result = JSON.parse(made.stdout.trim().split("\n").at(-1));
    assert.deepEqual([result.result, result.verdict, result.started], ["done", "machine", true]);
    assert.equal(fs.readFileSync(path.join(result.setAside, "workspace/old-work"), "utf8"), "keep earlier work");
    assert.equal(fs.readFileSync(path.join(home, "desktop/identity"), "utf8"), "keep this desktop");
    assert.equal(fs.readlinkSync(path.join(home, "bin")), `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
    assert.equal(readJSON(path.join(home, "run/link.json")).setup.role, "primary");
    const resident = readJSON(path.join(home, "run/serve.json"));
    const info = await request(resident, "GET", "kuvo/info");
    assert.equal(info.status, 200, info.text);
    const identity = fs.readFileSync(path.join(home, "machine-id"), "utf8");
    assert.match(identity, /^[a-f0-9]{32}$/);
    assert.match(fs.readFileSync(path.join(home, "run/launch.env"), "utf8"), /^PATH=/m);
    assert.equal(fs.readFileSync(cron, "utf8"), cronBefore +
      '@reboot sh "$HOME/.kuvo-code/bin/kuvo-start" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n');
    t.diagnostic(`fresh Linux machine made and answered in ${Math.round(performance.now() - began)} ms`);
    assert.equal(fs.existsSync(feed.calls), false);
    const unavailable = feed.archive + ".unavailable";
    fs.renameSync(feed.archive, unavailable);
    try {
      const status = install("status");
      assert.equal(status.status, 0, status.stdout + status.stderr);
      const { verdict, verb } = JSON.parse(status.stdout);
      assert.deepEqual({ verdict, verb }, { verdict: "machine", verb: null });
      const refused = install("new");
      assert.equal(refused.status, 1, refused.stdout + refused.stderr);
      assert.deepEqual(JSON.parse(refused.stdout), {
        result: "refused", verdict: "machine",
        message: "This computer is set up as one of your machines already: Kuvo uses what's here.",
      });
      assert.equal(install("update").status, 2);
      assert.equal(fs.existsSync(feed.calls), false);
    } finally {
      fs.renameSync(unavailable, feed.archive);
    }
    assert.equal(fs.readFileSync(path.join(home, "machine-id"), "utf8"), identity);
    assert.equal(readJSON(path.join(home, "run/serve.json")).pid, resident.pid);
    assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
    assert.deepEqual(fs.readdirSync(env.TMPDIR), []);
  } finally {
    stop();
  }
});

test("signed Windows installer makes a fresh computer that starts at sign-in", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "win32") return t.skip("Uses the native Windows installer.");
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const key = keypair();
  const media = path.join(root, "media");
  const tree = path.join(media, "files");
  const version = "0.8.0";
  const pin = "2.2.6";
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", pin);
  const payload = {
    "bin/box-version": Buffer.from(version + "\n"),
    "bin/kuvo-start": Buffer.from(starter),
    "bin/kuvo-box.exe": fs.readFileSync(binary.file),
    ...windowsRuntimeFiles(binary),
  };
  for (const [file, bytes] of Object.entries(payload)) write(path.join(tree, file), bytes, { mode: 0o700 });
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, engine: pin, launch: "rust",
    files: Object.fromEntries(Object.entries(payload).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(media, "fresh.tar");
  const packed = spawnSync("tar", ["cf", archive, "-C", tree, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
  assert.equal(packed.status, 0, packed.stderr);
  const bytes = gzipSync(fs.readFileSync(archive), { level: 1 });
  write(path.join(media, "fresh.tar.gz"), bytes);
  const pack = { url: "https://example.invalid/fresh.tar.gz", sha256: digest(bytes) };
  const feed = await engineFeed(t, media, undefined, { damageFirst: false });
  write(path.join(media, "boxes.json"), encode(envelope({ kuvo: "box/1", version, engine: pin, launch: "rust", spreads: true,
    pack, packs: { [target]: pack }, windows: { x86_64: feed.build } }, key)));
  const home = path.join(env.USERPROFILE, ".kuvo-code");
  // (Its sign-in task is registered for this test's home only, and removed by its uninstall.)
  const fixtureEnv = { ...env, KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_WINDOWS_TASK: "1" };
  const install = verb => spawnSync(binary.file, ["install-windows", verb, media, ".kuvo-code"], {
    cwd: env.USERPROFILE, env: fixtureEnv, encoding: "utf8", timeout: 180000,
  });
  const answer = (ran, code) => {
    assert.equal(ran.status, code, ran.error?.message ?? ran.stdout + ran.stderr);
    return JSON.parse(ran.stdout.trim().split("\n").at(-1));
  };
  const status = answer(install("status"), 0);
  assert.deepEqual([status.verdict, status.verb], ["fresh", "new"]);
  assert.equal(fs.existsSync(home), false);
  assert.equal(answer(install("move"), 1).message, "There's nothing to move on this computer: Kuvo is where it belongs already.");
  assert.equal(fs.existsSync(home), false);
  try {
    const began = performance.now();
    const made = answer(install("new"), 0);
    assert.deepEqual([made.result, made.verdict, made.started], ["done", "machine", true]);
    const selected = `versions/${version}-${pack.sha256.slice(0, 12)}/bin`;
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), selected);
    // The stable programs Task Scheduler starts, copied from the release; Unix's environment file isn't written.
    for (const name of ["Kuvo.exe", "kuvo-box.exe"]) assert.ok(fs.statSync(path.join(home, "bin", name)).isFile(), name);
    assert.deepEqual(fs.readFileSync(path.join(home, "bin/kuvo-box.exe")), payload["bin/kuvo-box.exe"]);
    assert.equal(fs.existsSync(path.join(home, "run/launch.env")), false);
    assert.match(fs.readFileSync(path.join(home, "machine-id"), "utf8"), /^[a-f0-9]{32}$/);
    const resident = readJSON(path.join(home, "run/serve.json"));
    const info = await request(resident, "GET", "kuvo/info");
    assert.equal(info.status, 200, info.text);
    t.diagnostic(`fresh Windows computer made and answered in ${Math.round(performance.now() - began)} ms`);
    const again = answer(install("status"), 0);
    assert.deepEqual([again.verdict, again.verb], ["machine", null]);
    assert.deepEqual(answer(install("new"), 1), {
      result: "refused", verdict: "machine",
      message: "This computer is set up as one of your machines already: Kuvo uses what's here.",
    });
    assert.equal(readJSON(path.join(home, "run/serve.json")).pid, resident.pid);
    assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
  } finally {
    const box = path.join(home, "bin/kuvo-box.exe");
    if (fs.existsSync(box)) {
      const removed = spawnSync(box, ["uninstall", "--startup"], { cwd: home, env: { ...fixtureEnv, KUVO_HOME: home }, encoding: "utf8", timeout: 60000 });
      assert.equal(removed.status, 0, removed.stdout + removed.stderr);
    }
  }
});

test("a Linux installer retries a failed first start and keeps its earlier files", { timeout: 180000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const interruptedLink = JSON.stringify({ mac: "A".repeat(43), macs: ["A".repeat(43)], phones: [] });
  const { env, home, cron, install, stop } = await freshLinuxInstaller(t, binary, `
if [ "$1" = box ] && [ -f "$HOME/refuse-start" ]; then
  printf '%s' '${interruptedLink}' > "$HOME/.kuvo-code/run/link.json"
  exit 1
fi
`);
  const fault = path.join(env.HOME, "refuse-start");
  const previousWork = path.join("workspace", "old-work");
  write(fault, "");
  write(path.join(home, previousWork), "keep earlier work");
  const old = completedWipeReceipt(env.HOME);
  try {
    const failed = install("new");
    assert.equal(failed.status, 1, failed.error?.message ?? failed.stdout + failed.stderr);
    const failure = JSON.parse(failed.stdout);
    assert.deepEqual([failure.result, failure.verdict, failure.started], ["failed", "fresh", false]);
    assert.deepEqual(readJSON(old.marker), { ...old.receipt, formatVersion: 1 });
    const firstId = fs.readFileSync(path.join(home, "machine-id"), "utf8");
    assert.equal(fs.readFileSync(path.join(failure.setAside, previousWork), "utf8"), "keep earlier work");
    const table = fs.readFileSync(cron, "utf8");
    const status = install("status");
    assert.equal(status.status, 0, status.error?.message ?? status.stdout + status.stderr);
    const { verdict, verb, offer, wipeReceipt } = JSON.parse(status.stdout);
    assert.deepEqual({ verdict, verb, offer, wipeReceipt }, { verdict: "fresh", verb: null, offer: "reinstall-local", wipeReceipt: old.receipt });
    fs.rmSync(fault);
    const made = install("new");
    assert.equal(made.status, 0, made.error?.message ?? made.stdout + made.stderr);
    const result = JSON.parse(made.stdout);
    assert.deepEqual([result.result, result.verdict, result.started], ["done", "machine", true]);
    assert.equal(fs.readFileSync(path.join(result.setAside, "machine-id"), "utf8"), firstId);
    assert.equal(fs.readFileSync(path.join(result.setAside, "run/link.json"), "utf8"), interruptedLink);
    const link = readJSON(path.join(home, "run/link.json"));
    assert.equal(link.setup.role, "primary");
    assert.notEqual(link.setup.id, old.receipt.setup);
    assert.equal(link.mac, undefined);
    assert.equal(fs.existsSync(old.marker), false);
    assert.notEqual(fs.readFileSync(path.join(home, "machine-id"), "utf8"), firstId);
    assert.equal(fs.readFileSync(path.join(failure.setAside, previousWork), "utf8"), "keep earlier work");
    assert.equal(fs.readFileSync(cron, "utf8"), table);
    assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
  } finally {
    stop();
  }
});

test("a fresh Linux install leaves the earlier home alone while its keeper is still running", { timeout: 15000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { env, home, cron, cronBefore, install } = await freshLinuxInstaller(t, binary);
  write(path.join(home, "run/off"), "");
  write(path.join(home, "workspace/old-work"), "keep earlier work");
  const writer = launch("/bin/sleep", ["30"], env, home);
  try {
    write(path.join(home, "run/box.pid"), String(writer.child.pid));
    const refused = install("new");
    assert.equal(refused.status, 1, refused.error?.message ?? refused.stdout + refused.stderr);
    assert.deepEqual(JSON.parse(refused.stdout), {
      result: "refused", verdict: "fresh",
      message: "Something is running in this computer's ~/.kuvo-code: Kuvo is installed there once that's stopped.",
    });
    assert.equal(writer.child.exitCode, null);
    assert.deepEqual(fs.readdirSync(home).sort(), ["run", "workspace"]);
    assert.equal(fs.readFileSync(path.join(home, "workspace/old-work"), "utf8"), "keep earlier work");
    assert.equal(fs.readFileSync(cron, "utf8"), cronBefore);
  } finally {
    await writer.stop();
  }
});

test("a Linux installer resumes after it was interrupted between publication and startup", { timeout: 120000 }, t => resumeLinuxInstall(t));
test("a Linux installer resumes between publishing the engine and the release", { timeout: 120000 }, t => resumeLinuxInstall(t, "release"));
test("a Linux installer resumes while setting earlier files aside", { timeout: 120000 }, t => resumeLinuxInstall(t, "archive"));

async function resumeLinuxInstall(t, boundary = "startup") {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { home, cron, cronBefore, install, begin, stop } = await freshLinuxInstaller(t, binary);
  const hold = path.join(path.dirname(cron), "hold-crontab");
  const oldWork = path.join("workspace", "old-work");
  const oldChat = path.join("chats", "old-chat");
  write(path.join(home, oldWork), "keep earlier work");
  write(path.join(home, oldChat), "keep earlier conversation");
  write(hold, "");
  const interrupted = begin("new");
  let cronPid;
  try {
    cronPid = await until(() => {
      const file = `${hold}.pid`;
      if (!fs.existsSync(file)) return;
      const value = Number(fs.readFileSync(file, "utf8"));
      return value > 1 ? value : undefined;
    }, "the installer reaches the pre-start crontab command", 60000);
    const machineId = path.join(home, "machine-id");
    const publishedId = fs.readFileSync(machineId, "utf8");
    const selected = fs.readlinkSync(path.join(home, "bin"));
    assert.equal(fs.existsSync(path.join(home, "run/serve.json")), false);
    assert.equal(fs.readFileSync(cron, "utf8"), cronBefore);
    assert.equal((await interrupted.stop()).signal, "SIGTERM");
    process.kill(cronPid);
    cronPid = undefined;
    fs.rmSync(hold);
    const engine = path.join(home, "engine");
    const engineInode = fs.statSync(engine).ino;
    if (boundary !== "startup") {
      // Recreate the earlier journal boundary before publishing the release.
      const staging = path.join(home, "updates/install/fresh-machine-media");
      fs.renameSync(path.join(home, "versions"), path.join(staging, "versions"));
      for (const file of ["bin", "folder-version.json", "machine-id", "run/launch.env"]) {
        fs.unlinkSync(path.join(home, file));
      }
      assert.equal(fs.existsSync(path.join(staging, "engine")), false);
      assert.equal(fs.existsSync(path.join(home, "versions")), false);
      if (boundary === "archive") {
        const marker = path.join(home, "updates/install/fresh-machine.json");
        const attempt = readJSON(marker);
        const aside = path.join(home, "trash", attempt.aside);
        fs.renameSync(engine, path.join(staging, "engine"));
        fs.renameSync(path.join(aside, "workspace"), path.join(home, "workspace"));
        write(marker, encode({ ...attempt, preserved: false }));
        assert.equal(fs.existsSync(path.join(home, "chats")), false);
        assert.equal(fs.readFileSync(path.join(aside, oldChat), "utf8"), "keep earlier conversation");
      }
    }
    const pending = install("status");
    assert.equal(pending.status, 0, pending.error?.message ?? pending.stdout + pending.stderr);
    const { verdict, verb } = JSON.parse(pending.stdout);
    assert.deepEqual({ verdict, verb }, { verdict: "fresh", verb: "new" });
    const resumed = install("new");
    assert.equal(resumed.status, 0, resumed.error?.message ?? resumed.stdout + resumed.stderr);
    const result = JSON.parse(resumed.stdout);
    assert.deepEqual([result.result, result.verdict, result.started], ["done", "machine", true]);
    const resumedId = fs.readFileSync(machineId, "utf8");
    if (boundary === "startup") assert.equal(resumedId, publishedId);
    else assert.match(resumedId.trim(), /^[0-9a-f]{32}$/);
    assert.equal(fs.statSync(engine).ino, engineInode);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), selected);
    assert.equal(fs.readFileSync(path.join(result.setAside, oldWork), "utf8"), "keep earlier work");
    assert.equal(fs.readFileSync(path.join(result.setAside, oldChat), "utf8"), "keep earlier conversation");
    assert.equal(fs.readdirSync(path.join(home, "trash")).length, 1);
    assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
  } finally {
    await interrupted.stop();
    if (cronPid !== undefined) process.kill(cronPid);
    stop();
  }
}

test("a Linux installer clears an earlier incomplete installation after making the new home", { timeout: 120000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { home, install, stop } = await freshLinuxInstaller(t, binary);
  const making = path.join(home, "updates/install/making");
  write(making, "1\n");
  write(path.join(home, "bin/kuvo-start"), "half an installation", { mode: 0o700 });
  try {
    const before = install("status");
    assert.equal(before.status, 0, before.error?.message ?? before.stdout + before.stderr);
    assert.equal(JSON.parse(before.stdout).verdict, "fresh");
    const made = install("new");
    assert.equal(made.status, 0, made.error?.message ?? made.stdout + made.stderr);
    const result = JSON.parse(made.stdout);
    assert.deepEqual([result.result, result.verdict, result.started], ["done", "machine", true]);
    assert.equal(fs.readFileSync(path.join(result.setAside, "bin/kuvo-start"), "utf8"), "half an installation");
    assert.equal(fs.existsSync(making), false);
    assert.equal(fs.existsSync(path.dirname(making)), false);
  } finally {
    stop();
  }
});

test("a Linux install stays complete when retired installer files cannot be removed", { timeout: 120000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { home, install, stop } = await freshLinuxInstaller(t, binary);
  const updates = path.join(home, "updates");
  const abandoned = path.join(updates, "install/abandoned");
  write(path.join(updates, "install/making"), "1\n");
  write(path.join(abandoned, "incomplete-download"), "discard this");
  fs.chmodSync(abandoned, 0o500);
  try {
    const made = install("new");
    const resident = readJSON(path.join(home, "run/serve.json"));
    assert.equal((await request(resident, "GET", "kuvo/info")).status, 200);
    assert.equal(made.status, 0, made.error?.message ?? made.stdout + made.stderr);
    const result = JSON.parse(made.stdout);
    assert.deepEqual([result.result, result.verdict], ["done", "machine"]);
    assert.equal(fs.existsSync(path.join(updates, "install")), false);
    const retired = fs.readdirSync(updates).find(folder => folder.startsWith("retired-install-"));
    assert.ok(retired, "the old staging must be retired even when deletion fails");
    assert.equal(fs.readFileSync(path.join(updates, retired, "abandoned/incomplete-download"), "utf8"), "discard this");
    const status = install("status");
    assert.equal(status.status, 0, status.error?.message ?? status.stdout + status.stderr);
    assert.equal(JSON.parse(status.stdout).verdict, "machine");
  } finally {
    for (const folder of fs.readdirSync(updates)) {
      const remaining = path.join(updates, folder, "abandoned");
      if (fs.existsSync(remaining)) fs.chmodSync(remaining, 0o700);
    }
    stop();
  }
});

test("signed Linux media moves the two released machines after they return", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const cache = process.env.KUVO_CONFORMANCE_RELEASED_MACHINES;
  if (binary.typescript || process.platform !== "linux" || !cache) {
    return t.skip("Supply the released machine fixtures for the Linux installer.");
  }
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const environment = isolatedEnv(root);
  const key = keypair();
  const { media, version, pack } = await linuxInstallMedia(t, binary, root, key);
  const install = (verb, account, _tools, extra) => spawnSync("/bin/sh", [path.join(media, "kuvo-install"), verb, ...extra], {
    cwd: account,
    env: { ...environment, HOME: account, TMPDIR: path.join(account, "tmp"), KUVO_TEST_RELEASE_KEY: key.key },
    encoding: "utf8", timeout: 90000,
  });
  const installedRelease = home => {
    const selected = fs.readlinkSync(path.join(home, "bin"));
    assert.equal(selected, `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
    assert.deepEqual(readJSON(path.join(home, selected, "../boxes.json")), readJSON(path.join(media, "boxes.json")));
  };
  for (const tag of ["v0.7.2", "v0.8.0-beta.1"]) {
    await checkReleasedMachine(t, { root, tag, fixture: path.join(cache, tag), environment, install, installedRelease });
  }
});

async function startReleasedWorkers({ account, home }, prior, environment) {
  const executable = path.join(home, "engine/2.0.32/opencode");
  fs.mkdirSync(path.dirname(executable), { recursive: true });
  fs.copyFileSync(path.join(prior, "opencode"), executable);
  fs.chmodSync(executable, 0o700);
  for (const file of ["kuvo-link.js", "kuvo-agents.js"]) fs.copyFileSync(path.join(prior, file), path.join(home, "bin", file));
  const env = { ...environment, HOME: account, TMPDIR: path.join(account, "tmp"), KUVO_HOME: home,
    XDG_DATA_HOME: path.join(home, "data"), XDG_CONFIG_HOME: path.join(home, "config"),
    XDG_STATE_HOME: path.join(home, "state"), XDG_CACHE_HOME: path.join(home, "cache"), OPENCODE_PASSWORD: "fixture-password" };
  const engine = launch(executable, ["serve", "--port", "0", "--hostname", "127.0.0.1"], env, path.join(home, "workspace"), "pipe");
  let output = "";
  engine.child.stdout.on("data", chunk => { output += chunk; });
  let oldLink, supervisor, bridgePid, bridgeStart;
  const startIdentity = pid => {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      return stat.slice(stat.lastIndexOf(")") + 2).split(" ")[19];
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  };
  const stop = async () => {
    await Promise.all([engine.stop(), oldLink?.stop(), supervisor?.stop()]);
    if (bridgeStart && startIdentity(bridgePid) === bridgeStart) {
      try { process.kill(bridgePid, "SIGTERM"); }
      catch (error) { if (error.code !== "ESRCH") throw error; }
    }
  };
  try {
    const listening = await until(() => /server listening[^\n]*127\.0\.0\.1:(\d+)/i.exec(output + engine.log()),
      () => "the released engine did not answer\n" + output + engine.log(), 30000);
    const port = Number(listening[1]);
    write(path.join(home, "run/engine.json"), JSON.stringify({ pid: engine.child.pid, port, password: env.OPENCODE_PASSWORD, version: "2.0.32", notes: {} }));
    oldLink = launch(executable, [path.join(home, "bin/kuvo-link.js"), "run"], { ...env, BUN_BE_BUN: "1" }, home);
    await until(() => fs.existsSync(path.join(home, "run/link.pid")) && Number(fs.readFileSync(path.join(home, "run/link.pid"), "utf8")) === oldLink.child.pid,
      () => "the released link did not start\n" + oldLink.log());
    const reserve = createServer();
    reserve.listen(0, "127.0.0.1");
    await once(reserve, "listening");
    const agentsPort = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    supervisor = launch("/bin/sh", ["-c", 'while kill -0 "$1" 2>/dev/null; do "$2" "$3" >>"$4" 2>&1; sleep 5; done',
      "kuvo-agents", String(engine.child.pid), executable, path.join(home, "bin/kuvo-agents.js"), path.join(home, "run/agents.log")],
      { ...env, BUN_BE_BUN: "1", KUVO_AGENTS_REMOTE: "1", KUVO_AGENTS_HOME: path.join(home, "agents"),
        KUVO_AGENTS_PORT: String(agentsPort), KUVO_AGENTS_PASSWORD: "fixture-agents", KUVO_ENGINE_PORT: String(port), KUVO_ENGINE_PID: String(engine.child.pid) }, home);
    write(path.join(home, "run/agents.pid"), String(supervisor.child.pid));
    bridgePid = await until(() => {
      try { return readJSON(path.join(home, "run/bridge.json")).pid; } catch { return undefined; }
    }, "the released agents bridge did not start", 30000);
    bridgeStart = startIdentity(bridgePid);
    return { env, engine, oldLink, supervisor, bridgePid, stop };
  } catch (error) {
    await stop();
    throw error;
  }
}

test("a signed installer takes over a live released 0.7.2 machine", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const cache = process.env.KUVO_CONFORMANCE_RELEASED_MACHINES;
  const prior = process.env.KUVO_CONFORMANCE_RELEASED_ENGINE;
  if (binary.typescript || process.platform !== "linux" || !cache || !prior) {
    return t.skip("Supply the released 0.7.2 engine and programs.");
  }
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const environment = isolatedEnv(root);
  const key = keypair();
  const { media, version, pack } = await linuxInstallMedia(t, binary, root, key);
  const { account, home, identity, link, before, legacyBin } = seedReleasedMachine(root, "v0.7.2", path.join(cache, "v0.7.2"));
  const workers = await startReleasedWorkers({ account, home }, prior, environment);
  const { env, engine, oldLink, supervisor } = workers;
  const install = () => spawnSync("/bin/sh", [path.join(media, "kuvo-install"), "released-machine", "--identity", identity], {
    cwd: account, env: { ...env, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 90000,
  });
  try {

    const launching = path.join(home, "run/.launching");
    fs.mkdirSync(launching);
    const starting = install();
    assert.equal(starting.status, 4, starting.stdout + starting.stderr);
    assert.ok(fs.statSync(launching).isDirectory());
    fs.rmdirSync(launching);
    const unrelated = launch("/bin/sleep", ["60"], env, home);
    try {
      write(path.join(home, "run/box.pid"), String(unrelated.child.pid));
      const refused = install();
      assert.equal(refused.status, 4, refused.stdout + refused.stderr);
      for (const pid of [unrelated.child.pid, engine.child.pid, oldLink.child.pid, supervisor.child.pid, workers.bridgePid]) {
        assert.ok(fs.readFileSync(`/proc/${pid}/cmdline`).length > 0, "a refused handoff must leave each live writer alone");
      }
    } finally {
      await unrelated.stop();
      fs.rmSync(path.join(home, "run/box.pid"), { force: true });
    }
    write(path.join(launching, "released-install.json"), JSON.stringify({ pid: unrelated.child.pid, startIdentity: "an earlier start" }));
    const upgraded = install();
    assert.equal(upgraded.status, 0, upgraded.stdout + upgraded.stderr);
    assert.deepEqual(JSON.parse(upgraded.stdout), { result: "done", started: true });
    await Promise.all([engine.exited, oldLink.exited, supervisor.exited]);
    assert.ok(!fs.existsSync(`/proc/${workers.bridgePid}/cmdline`) || !fs.readFileSync(`/proc/${workers.bridgePid}/cmdline`).length,
      "the earlier agents bridge must stop as well");
    const selected = fs.readlinkSync(path.join(home, "bin"));
    assert.equal(selected, `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
    const ready = readJSON(path.join(home, "run/serve.json"));
    assert.equal((await request(ready, "GET", "kuvo/info")).status, 200);
    assert.equal(readJSON(link).key, before.key);
    assert.equal(readJSON(link).secret, before.secret);
    assert.equal(fs.readFileSync(path.join(home, "workspace/notes"), "utf8"), "work kept on the released machine");
    assert.equal(fs.existsSync(launching), false);
  } finally {
    await workers.stop();
    if (fs.lstatSync(path.join(home, "bin")).isSymbolicLink()) {
      const stopped = spawnSync("/bin/sh", [legacyBin, "off"], { cwd: home, env, encoding: "utf8", timeout: 15000 });
      assert.equal(stopped.status, 0, stopped.stdout + stopped.stderr);
    }
  }
});

test("the main sends signed installer media to a returning 0.7.2 machine", { timeout: 150000 }, async t => {
  const binary = boxBinary();
  const cache = process.env.KUVO_CONFORMANCE_RELEASED_MACHINES;
  if (binary.typescript || process.platform !== "linux" || !cache) {
    return t.skip("Supply the released machine fixture for the Linux SSH installer.");
  }
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const environment = isolatedEnv(root);
  const key = keypair();
  const { media, tree, version, pack, bytes } = await linuxInstallMedia(t, binary, root, key, `
if [ "\${1:-}" = box ] && [ ! -f "$HOME/.kuvo-code/run/keeper-start-refused" ]; then
  touch "$HOME/.kuvo-code/run/keeper-start-refused"
  exit 1
fi
`);
  const returned = seedReleasedMachine(root, "v0.7.2", path.join(cache, "v0.7.2"));
  // (Its update brings it into the main's setup too, which the main writes under its relay lease.)
  const fleet = await bench(t);
  const env = { KUVO_TEST_RELEASE_KEY: key.key };
  const mac = await fleet.computer("main", binary, () => env);
  const home = mac.home;
  const selected = `versions/${version}-${pack.sha256.slice(0, 12)}`;
  fs.cpSync(tree, path.join(home, selected), { recursive: true });
  fs.copyFileSync(path.join(media, "boxes.json"), path.join(home, selected, "boxes.json"));
  write(path.join(home, selected, "pack"), bytes);
  fs.symlinkSync(selected + "/bin", path.join(home, "bin"));
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "machines.json"), encode([{ destination: "released-lab", identity: returned.identity }]));
  const online = path.join(root, "online");
  const reached = path.join(root, "reached");
  const fake = path.join(environment.HOME, "ssh-fixture");
  write(fake, `#!/bin/sh
printf 'ssh\\n' >> "$KC_REACHED"
[ -f "$KC_ONLINE" ] || exit 255
for command do :; done
export HOME="$KC_REMOTE_HOME"
exec /bin/sh -c "$command"
`, { mode: 0o700 });
  const releaseFeed = createServer((request, response) => {
    if (request.url !== "/boxes.json") return response.writeHead(404).end();
    response.end(fs.readFileSync(path.join(media, "boxes.json")));
  });
  releaseFeed.listen(0, "127.0.0.1");
  await once(releaseFeed, "listening");
  const main = mac.start(binary, { KUVO_TEST_SSH: fake, KC_ONLINE: online,
    KC_REACHED: reached, KC_REMOTE_HOME: returned.account,
    KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${releaseFeed.address().port}/boxes.json` });
  let workers;
  try {
    assert.equal((await request(await main.ready(), "GET", "kuvo/info")).status, 200);
    await until(() => fs.existsSync(reached), () => `the main should try the saved SSH address\n${main.log()}`, 15000);
    assert.equal(fs.existsSync(path.join(returned.home, "folder-version.json")), false);
    // While it can't be reached, the main waits for it quietly: nothing it shows reads as an error.
    const server = await main.ready();
    const unwelcome = /can.t (be )?reach|couldn.t be (read|checked)|released machine|fail/i;
    const listed = await request(server, "GET", "kuvo/computers");
    assert.equal(listed.status, 200, listed.text);
    const shown = [listed.json.fleetUpdate?.title, listed.json.fleetUpdate?.detail,
      ...listed.json.computers.flatMap(row => [row.title, row.fleetUpdate?.line?.words])];
    for (const words of shown) assert.doesNotMatch(words ?? "", unwelcome, listed.text);
    assert.equal(listed.json.fleetUpdate?.failed ?? 0, 0, listed.text);
    const update = await request(server, "GET", "kuvo/update");
    assert.equal(update.status, 200, update.text);
    assert.notEqual(update.json.last?.result, "failed", update.text);
    assert.doesNotMatch(update.json.message ?? "", unwelcome, update.text);
    if (process.env.KUVO_CONFORMANCE_RELEASED_ENGINE) {
      workers = await startReleasedWorkers(returned, process.env.KUVO_CONFORMANCE_RELEASED_ENGINE, environment);
    }
    const started = performance.now();
    write(online, "");
    const ready = await until(() => {
      try { return readJSON(path.join(returned.home, "run/serve.json")); } catch { return undefined; }
    }, () => `the returning machine should answer from the Rust keeper\n${main.log()}`, 90000);
    assert.equal((await request(ready, "GET", "kuvo/info")).status, 200);
    if (workers) await Promise.all([workers.engine.exited, workers.oldLink.exited, workers.supervisor.exited]);
    assert.equal(fs.readlinkSync(path.join(returned.home, "bin")), selected + "/bin");
    assert.equal(fs.existsSync(path.join(returned.home, "run/keeper-start-refused")), true);
    assert.equal(readJSON(returned.link).key, returned.before.key);
    assert.equal(readJSON(returned.link).secret, returned.before.secret);
    assert.equal(fs.readFileSync(path.join(returned.home, "workspace/notes"), "utf8"), "work kept on the released machine");
    const answered = performance.now();
    const reservation = path.join(returned.account, ".kuvo-code-adding");
    const installer = path.join(returned.home, "updates/install");
    await until(() => !fs.lstatSync(reservation, { throwIfNoEntry: false }) && !fs.existsSync(installer),
      () => `the SSH reservation and installer staging should clear\n${main.log()}`);
    t.diagnostic(`the returning 0.7.2 machine answered in ${Math.round(answered - started)} ms`);
    t.diagnostic(`its SSH reservation and staging cleared in ${Math.round(performance.now() - answered)} ms more`);
  } finally {
    releaseFeed.close();
    releaseFeed.closeAllConnections();
    await main.stop();
    await workers?.stop();
    if (fs.lstatSync(path.join(returned.home, "bin")).isSymbolicLink()) {
      const stopped = spawnSync("/bin/sh", [returned.legacyBin, "off"], {
        cwd: returned.home, env: { ...environment, HOME: returned.account, TMPDIR: path.join(returned.account, "tmp") },
        encoding: "utf8", timeout: 15000,
      });
      assert.equal(stopped.status, 0, stopped.stderr);
    }
  }
});

// A released Mac's own machines come along with its move: the signed released-machine update
// that reaches each over SSH also makes it a member of the moved Mac's setup, by the trust it
// already had in that Mac, keeping its own work. The main here is a moved Mac's: the main of its
// own setup, with its installed release, machines.json and phone-link.json as the move leaves them.
// A link's public key, from the private key it keeps (X25519, as the link's keys are).
const linkPublic = raw => createPublicKey(createPrivateKey({
  key: Buffer.concat([Buffer.from("302e020100300506032b656e04220420", "hex"), Buffer.from(raw, "base64url")]),
  format: "der", type: "pkcs8",
})).export({ format: "der", type: "spki" }).subarray(12).toString("base64url");

async function broughtAlong(t, { tag = "v0.7.2", phone = false, online = true, trusted = false, live, stray = false } = {}) {
  const binary = boxBinary();
  const cache = process.env.KUVO_CONFORMANCE_RELEASED_MACHINES;
  const programs = live === "v0.8.0-beta.1" ? process.env.KUVO_CONFORMANCE_RELEASED_BETA1
    : live === "v0.7.2" ? process.env.KUVO_CONFORMANCE_RELEASED_ENGINE : "";
  if (binary.typescript || process.platform !== "linux" || !cache || programs === undefined) {
    t.skip("Supply the released machine fixture (and, live, its programs) for the Linux SSH installer.");
    return undefined;
  }
  const root = fs.realpathSync(scratch());
  // (Its machine stopped before its folder goes.)
  const stops = [];
  t.after(() => {
    for (const stop of stops) stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const environment = isolatedEnv(root);
  const key = keypair();
  const { media, tree, version, pack, bytes } = await linuxInstallMedia(t, binary, root, key);
  const returned = seedReleasedMachine(root, tag, path.join(cache, tag));
  // (A 0.7.2 Mac with no phones never linked its machines: no link there.)
  if (tag === "v0.7.2" && !phone) fs.rmSync(returned.link);
  // (`trusted`: the beta.1 machine's Mac is this one: its link names this Mac's key, which the
  // moved Mac's setup is led by.)
  const macKey = Buffer.alloc(32, 9).toString("base64url");
  if (trusted) {
    const before = readJSON(returned.link);
    write(returned.link, JSON.stringify(before).replaceAll(before.mac, linkPublic(macKey)));
  }
  const reached = path.join(root, "reached");
  const reachable = path.join(root, "online");
  // (What each SSH command was sent, in bytes, one line each.)
  const sent = path.join(root, "sent");
  if (online) write(reachable, "");
  const fake = path.join(root, "ssh-fixture");
  write(fake, `#!/bin/sh
printf 'ssh\\n' >> "$KC_REACHED"
[ -f "$KC_ONLINE" ] || exit 255
for command do :; done
export HOME="$KC_REMOTE_HOME"
given=$(mktemp)
cat >"$given"
wc -c <"$given" | tr -d ' ' >> "$KC_SENT"
/bin/sh -c "$command" <"$given"
status=$?
rm -f "$given"
exit $status
`, { mode: 0o700 });
  const releaseFeed = createServer((request, response) => {
    if (request.url !== "/boxes.json") return response.writeHead(404).end();
    response.end(fs.readFileSync(path.join(media, "boxes.json")));
  });
  releaseFeed.listen(0, "127.0.0.1");
  await once(releaseFeed, "listening");
  stops.push(() => { releaseFeed.close(); releaseFeed.closeAllConnections(); });
  const fleet = await bench(t);
  const mac = await fleet.computer("mac", binary, () => ({
    KUVO_TEST_SSH: fake, KC_ONLINE: reachable, KC_REACHED: reached, KC_SENT: sent, KC_REMOTE_HOME: returned.account,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${releaseFeed.address().port}/boxes.json`,
  }));
  if (trusted) {
    write(path.join(mac.home, "run/link.json"), JSON.stringify({ phones: [], name: "mac", key: macKey,
      secret: Buffer.alloc(32, 10).toString("base64url") }));
  }
  const selected = `versions/${version}-${pack.sha256.slice(0, 12)}`;
  fs.cpSync(tree, path.join(mac.home, selected), { recursive: true });
  fs.copyFileSync(path.join(media, "boxes.json"), path.join(mac.home, selected, "boxes.json"));
  write(path.join(mac.home, selected, "pack"), bytes);
  fs.symlinkSync(selected + "/bin", path.join(mac.home, "bin"));
  write(path.join(mac.home, "machines.json"), encode([{ destination: "released-lab", identity: returned.identity }]));
  if (phone) {
    write(path.join(mac.home, "phone-link.json"), encode({
      machines: { "released-lab": { name: "released-lab", key: linkPublic(returned.before.key), anotherMac: false } }, phones: [],
    }));
  }
  stops.push(() => {
    if (fs.lstatSync(path.join(returned.home, "bin"), { throwIfNoEntry: false })?.isSymbolicLink()) {
      spawnSync("/bin/sh", [returned.legacyBin, "off"], {
        cwd: returned.home, env: { ...environment, HOME: returned.account, TMPDIR: path.join(returned.account, "tmp") },
        encoding: "utf8", timeout: 15000,
      });
    }
  });
  // The machine as its Mac left it when its app updated: running on its own.
  let workers;
  if (live === "v0.8.0-beta.1") workers = await startBeta1Workers(returned, programs, environment);
  if (live === "v0.7.2") workers = await startReleasedWorkers(returned, programs, environment);
  if (workers) stops.unshift(() => { workers.stop(); });
  let unrelated;
  if (stray) {
    // A process the machine's record names that isn't the machine's: never touched.
    unrelated = launch("/bin/sleep", ["300"], environment, returned.home);
    write(path.join(returned.home, "run/box.pid"), String(unrelated.child.pid));
    stops.unshift(() => { unrelated.child.kill("SIGTERM"); });
  }
  const main = mac.start();
  const server = await main.ready();
  const computers = async record => {
    const listed = await request(record, "GET", "kuvo/computers");
    assert.equal(listed.status, 200, listed.text);
    return listed.json.computers;
  };
  const setupOf = async record => (await request(record, "GET", "kuvo/setup")).json;
  const machine = () => {
    try { return readJSON(path.join(returned.home, "run/serve.json")); } catch { return undefined; }
  };
  const sends = () => (fs.existsSync(sent) ? fs.readFileSync(sent, "utf8").trim().split("\n").map(Number) : [])
    .filter(bytes => bytes > 100000).length;
  const waitingOn = () => {
    try { return readJSON(path.join(mac.home, "run/released-machines.json"))["released-lab"]; } catch { return undefined; }
  };
  return { main, server, returned, reachable, reached, computers, setupOf, machine, selected, workers, unrelated, sends, waitingOn };
}

const alive = pid => {
  try { return !/^\S+ \(.*\) Z/.test(fs.readFileSync(`/proc/${pid}/stat`, "utf8")); } catch { return false; }
};

// A beta.1 machine's own processes, as its keeper starts them: its keeper loop, engine, agents
// supervisor and bridge, from that release's programs.
async function startBeta1Workers({ account, home }, programs, environment) {
  fs.cpSync(path.join(programs, "bin"), path.join(home, "bin"), { recursive: true, force: true });
  fs.cpSync(path.join(programs, "engine"), path.join(home, "engine"), { recursive: true });
  for (const file of ["launch.env", "launch.notes"]) fs.copyFileSync(path.join(programs, "run", file), path.join(home, "run", file));
  const env = { ...environment, HOME: account, TMPDIR: path.join(account, "tmp") };
  const started = spawnSync("/bin/sh", [path.join(home, "bin/kuvo-start")], { cwd: account, env, encoding: "utf8", timeout: 30000 });
  assert.equal(started.status, 0, started.stdout + started.stderr);
  const pids = await until(() => {
    try {
      const keeper = Number(fs.readFileSync(path.join(home, "run/box.pid"), "utf8"));
      const supervisor = Number(fs.readFileSync(path.join(home, "run/agents.pid"), "utf8"));
      const engine = readJSON(path.join(home, "run/engine.json")).pid;
      const bridge = readJSON(path.join(home, "run/bridge.json")).pid;
      const all = { keeper, supervisor, engine, bridge };
      return Object.values(all).every(alive) ? all : undefined;
    } catch { return undefined; }
  }, "the beta.1 machine's keeper should start its engine and agents bridge", 60000);
  return {
    pids,
    // (Only these, the ones this started, and only while they run.)
    stop() {
      for (const pid of [pids.keeper, pids.supervisor, pids.bridge, pids.engine]) {
        if (alive(pid)) try { process.kill(pid, "SIGTERM"); } catch {}
      }
    },
  };
}

async function bothListed(scene) {
  const { main, server, returned, computers, machine } = scene;
  const record = await until(machine, () => `the machine should answer from its new keeper\n${main.log()}`, 90000);
  let seen = [];
  await until(async () => {
    seen = [await computers(server), await computers(record).catch(error => error.message)];
    return seen[0].length === 2 && seen[1].length === 2;
  }, () => `both computers should list both\n${JSON.stringify(seen)}\n${main.log()}`, 60000);
  const link = readJSON(returned.link);
  assert.equal(link.setup.role, "member");
  assert.equal(link.setup.id, (await scene.setupOf(server)).setup);
  assert.equal(fs.readFileSync(path.join(returned.home, "workspace/notes"), "utf8"), "work kept on the released machine");
  return { record, link };
}

test("a moved 0.7.2 Mac brings its SSH machine with no phone along: both linked and listed, its work kept", { timeout: 240000 }, async t => {
  const scene = await broughtAlong(t);
  if (!scene) return;
  const { record } = await bothListed(scene);
  const names = (await scene.computers(scene.server)).map(row => row.name ?? row.title);
  assert.ok(names.some(name => /released-lab/.test(name ?? "")), JSON.stringify(names));
  assert.equal(fs.readlinkSync(path.join(scene.returned.home, "bin")), scene.selected + "/bin");
  assert.equal((await request(record, "GET", "kuvo/info")).status, 200);
});

test("a moved 0.7.2 Mac brings its phone-linked machine along once, by the key it knew", { timeout: 240000 }, async t => {
  const scene = await broughtAlong(t, { phone: true });
  if (!scene) return;
  const { link } = await bothListed(scene);
  assert.equal(link.key, scene.returned.before.key);
  assert.equal(link.secret, scene.returned.before.secret);
  const keys = (await scene.computers(scene.server)).map(row => row.key);
  assert.equal(new Set(keys).size, 2, JSON.stringify(keys));
  assert.ok(keys.includes(linkPublic(scene.returned.before.key)), JSON.stringify(keys));
});

test("a moved Mac's machine that was off is brought along when it's back, quietly until then", { timeout: 240000 }, async t => {
  const scene = await broughtAlong(t, { online: false });
  if (!scene) return;
  await until(() => fs.existsSync(scene.reached), () => `the main should try the saved SSH address\n${scene.main.log()}`, 30000);
  const listed = await request(scene.server, "GET", "kuvo/computers");
  const unwelcome = /can.t (be )?reach|couldn.t be (read|checked)|released machine|fail/i;
  for (const words of [listed.json.fleetUpdate?.title, listed.json.fleetUpdate?.detail,
    ...listed.json.computers.flatMap(row => [row.title, row.fleetUpdate?.line?.words])]) {
    assert.doesNotMatch(words ?? "", unwelcome, listed.text);
  }
  assert.equal(listed.json.computers.length, 1, listed.text);
  write(scene.reachable, "");
  await bothListed(scene);
});

test("a moved beta.1 Mac brings along its machine, which trusts that Mac", { timeout: 240000 }, async t => {
  const scene = await broughtAlong(t, { tag: "v0.8.0-beta.1", trusted: true });
  if (!scene) return;
  const before = readJSON(scene.returned.link);
  const { link } = await bothListed(scene);
  assert.equal(link.key, before.key);
});

test("a running beta.1 machine has its own processes stopped and is updated and brought along in one go", { timeout: 300000 }, async t => {
  const scene = await broughtAlong(t, { tag: "v0.8.0-beta.1", trusted: true, live: "v0.8.0-beta.1" });
  if (!scene) return;
  await bothListed(scene);
  for (const [name, pid] of Object.entries(scene.workers.pids)) assert.equal(alive(pid), false, `the beta.1 ${name} should have stopped`);
  assert.equal(scene.sends(), 1, "the media went once");
  assert.equal(scene.waitingOn(), undefined);
});

test("a running 0.7.2 machine has its own processes stopped and is updated and brought along in one go", { timeout: 300000 }, async t => {
  const scene = await broughtAlong(t, { phone: true, live: "v0.7.2" });
  if (!scene) return;
  await bothListed(scene);
  const { engine, oldLink, supervisor, bridgePid } = scene.workers;
  for (const pid of [engine.child.pid, oldLink.child.pid, supervisor.child.pid, bridgePid]) assert.equal(alive(pid), false);
  assert.equal(scene.sends(), 1, "the media went once");
  assert.equal(scene.waitingOn(), undefined);
});

test("a released machine's install that can't finish backs off, keeps its media, says why, and never touches a process outside that home", { timeout: 300000 }, async t => {
  const scene = await broughtAlong(t, { stray: true });
  if (!scene) return;
  const tries = [];
  await until(() => {
    const waits = scene.waitingOn();
    if (waits && tries.at(-1)?.tries !== waits.tries) tries.push(waits);
    return tries.length >= 3;
  }, () => `the main should keep trying, waiting longer each time\n${JSON.stringify(tries)}\n${scene.main.log()}`, 120000);
  assert.equal(tries.at(-1).state, "waiting");
  assert.match(tries.at(-1).reason, /still running/i);
  assert.ok(tries[2].next - tries[1].next > tries[1].next - tries[0].next, JSON.stringify(tries));
  assert.ok(alive(scene.unrelated.child.pid), "a process outside that home is never stopped");
  assert.equal(scene.sends(), 1, "the media went once, however many tries");
  assert.equal((await scene.computers(scene.server)).length, 1);
  // The computers list carries it as still joining, with one typed state, beside its computers.
  const listed = await request(scene.server, "GET", "kuvo/computers");
  assert.equal(listed.json.joining?.length, 1, listed.text);
  const [joining] = listed.json.joining;
  assert.equal(joining.id, "released-lab");
  assert.equal(joining.kind, "machine");
  const { state, tries: tried, next, ...rest } = joining.joining;
  assert.deepEqual({ ...rest, since: typeof rest.since }, { reason: "busy", since: "number" });
  assert.ok(tried >= 1 && typeof next === "number", listed.text);
  // Its row says where it stands, in plain words: just started, waiting (and why), or trying now.
  const says = {
    starting: ["Finishing the update…", "Finishing the update…"],
    waiting: ["Waiting to finish…", /^released-lab is busy, trying again in /],
    trying: ["Trying again…", "Trying again now…"],
  }[state];
  assert.ok(says, listed.text);
  assert.equal(joining.title, says[0]);
  if (typeof says[1] === "string") assert.equal(joining.detail, says[1]);
  else assert.match(joining.detail, says[1]);
  assert.ok(Math.abs(joining.joining.since - tries[0].since) < 1000, listed.text);
  assert.deepEqual(joining.actions, []);
  assert.ok(!listed.json.computers.some(row => row.id === "released-lab"));
  // Try Again: its next try at once, long before its wait was up.
  const retry = (id, headers = { "x-kuvo-from": "mac" }) =>
    request(scene.server, "POST", "kuvo/computers/joining/retry", { id }, headers);
  assert.equal((await retry("released-lab", {})).status, 403, "only this computer's app tries again");
  const unknown = await retry("elsewhere");
  assert.equal(unknown.status, 404, unknown.text);
  const waited = scene.waitingOn();
  const again = await retry("released-lab");
  assert.equal(again.status, 202, again.text);
  await until(() => scene.waitingOn()?.tries > waited.tries,
    () => `Try Again should try at once\n${JSON.stringify(scene.waitingOn())}`, 15000);
  assert.ok(Date.now() < waited.next, `tried again before its wait was up: ${JSON.stringify(waited)}`);
  assert.equal(scene.sends(), 1, "Try Again sends no media again");
  // Once nothing of another's runs there, the next try finishes, from the media it kept.
  scene.unrelated.child.kill("SIGTERM");
  await scene.unrelated.exited;
  fs.rmSync(path.join(scene.returned.home, "run/box.pid"));
  await bothListed(scene);
  assert.equal(scene.sends(), 1);
  // (The round that finished it says so as it ends.)
  await until(() => scene.waitingOn() === undefined, () => JSON.stringify(scene.waitingOn()), 30000);
  assert.equal((await request(scene.server, "GET", "kuvo/computers")).json.joining, undefined);
  assert.equal(fs.existsSync(path.join(scene.returned.home, "updates/install/media")), false);
});

test("a machine that trusts another Mac is updated but not brought into this Mac's setup", { timeout: 240000 }, async t => {
  const scene = await broughtAlong(t, { tag: "v0.8.0-beta.1" });
  if (!scene) return;
  const before = readJSON(scene.returned.link);
  assert.ok(before.mac || before.macs?.length, "the beta.1 machine trusts its own Mac");
  const record = await until(scene.machine, () => `the machine should answer from its new keeper\n${scene.main.log()}`, 90000);
  assert.equal((await request(record, "GET", "kuvo/info")).status, 200);
  // Rounds after its update find nothing more to do there.
  await new Promise(resolve => setTimeout(resolve, 5000));
  assert.equal((await scene.computers(scene.server)).length, 1);
  const link = readJSON(scene.returned.link);
  assert.notEqual(link.setup?.id, (await scene.setupOf(scene.server)).setup);
  assert.equal(link.key, before.key);
});

function macInstallerBundle(profile, identifier) {
  const bundle = path.join(profile, "Fixture.app");
  write(path.join(bundle, "Contents/Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>${identifier}</string></dict></plist>`);
  return bundle;
}

test("the Mac installer recognizes another spelling of the same home", t => {
  if (boxBinary().typescript || process.platform !== "darwin") return t.skip("Uses the native Mac installer.");
  const { binary, env } = box(t);
  const bundle = macInstallerBundle(env.HOME, "run.kuvo.code.alias-fixture");
  const home = path.join(env.HOME, ".kuvo-code");
  const ask = root => spawnSync(binary.file, ["install", "--status", "--root", root, "--app", bundle], {
    cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
  });
  const current = ask(".kuvo-code");
  const alias = ask(".KuVo-CoDe");
  for (const answer of [current, alias]) {
    assert.equal(answer.status, 0, answer.error?.message ?? answer.stdout + answer.stderr);
  }
  assert.deepEqual(JSON.parse(alias.stdout), JSON.parse(current.stdout));
  assert.equal(ask(".kuvo-demo").status, 2);
  macInstallerBundle(env.HOME, "run.kuvo.code");
  const refused = ask(".KuVo-CoDe");
  assert.equal(refused.status, 1, refused.error?.message ?? refused.stdout + refused.stderr);
  assert.deepEqual(JSON.parse(refused.stdout), {
    result: "refused", message: "Kuvo itself sets up ~/.kuvo-code only.",
  });
  assert.equal(fs.existsSync(home), false);
  assert.equal(fs.existsSync(path.join(env.HOME, ".KuVo-CoDe")), false);
});

test("the Mac installer preserves a machine and the earlier app's home", t => {
  if (boxBinary().typescript || process.platform !== "darwin") return t.skip("Uses the native Mac installer.");
  const { binary, env, key, release, body } = box(t);
  const identifier = "run.kuvo.code.installer-fixture";
  const bundle = macInstallerBundle(env.HOME, identifier);
  const home = path.join(env.HOME, ".kuvo-code");
  const legacy = path.join(env.HOME, "Library/Application Support", identifier);
  write(path.join(home, "box/kind"), "machine\n");
  write(path.join(home, "bin/kuvo-start"), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  write(path.join(home, `engine/${body.engine}/opencode`), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  write(path.join(home, "workspace/notes"), "machine's own work");
  write(path.join(legacy, "Chats/c1/notes.md"), "the earlier app's work");
  write(path.join(release, "box.tar.gz"), "pack");
  write(path.join(release, "boxes.json"), encode(envelope({
    ...body, launch: "rust", packs: { [target]: body.pack },
  }, key)));
  const entry = path.join(release, "kuvo-install");
  fs.copyFileSync(new URL("../../box/resources/install/kuvo-install", import.meta.url), entry);
  fs.copyFileSync(binary.file, path.join(release, "kuvo-install-bin"));
  const replies = ["status", "move", "new"].map(verb => {
    const run = spawnSync("/bin/sh", [entry, verb, "--app", bundle], {
      cwd: env.HOME, env: { ...env, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(run.error);
    const { verdict, verb: offered, message, result } = JSON.parse(run.stdout);
    return [run.status, verdict, offered ?? result, message];
  });
  assert.deepEqual(replies, [
    [0, "two", undefined, (boxBinary().typescript ? "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: putting them together isn't in this version yet." : "This Mac is part of another setup. Unlink it there first (its conversations, projects and bots stay on it), then add it here.")],
    [1, "two", "refused", (boxBinary().typescript ? "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: putting them together isn't in this version yet." : "This Mac is part of another setup. Unlink it there first (its conversations, projects and bots stay on it), then add it here.")],
    [1, "two", "refused", "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: both stay as they are."],
  ]);
  assert.equal(fs.readFileSync(path.join(home, "workspace/notes"), "utf8"), "machine's own work");
  assert.equal(fs.readFileSync(path.join(legacy, "Chats/c1/notes.md"), "utf8"), "the earlier app's work");
  assert.deepEqual(fs.readdirSync(home).sort(), ["bin", "box", "engine", "workspace"]);
});

test("a release that starts Rust is never installed from its compatibility pack, even without its installer program", t => {
  if (process.platform === "win32") return t.skip("kuvo-install is the Mac and Linux installer.");
  const { env, key, release, body } = box(t);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.media-fixture") : undefined;
  const home = path.join(env.HOME, ".kuvo-code");
  write(path.join(release, `box-${body.version}.tar.gz`), "pack");
  write(path.join(release, "boxes.json"), encode(envelope({ ...body, launch: "rust", packs: { [target]: body.pack } }, key)));
  const entry = path.join(release, "kuvo-install");
  fs.copyFileSync(new URL("../../box/resources/install/kuvo-install", import.meta.url), entry);
  for (const verb of ["status", "new", "move"]) {
    const run = spawnSync("/bin/sh", [entry, verb, ...(bundle ? ["--app", bundle] : [])], {
      cwd: env.HOME, env: { ...env, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(run.error);
    assert.equal(run.status, 1, verb);
    assert.deepEqual(JSON.parse(run.stdout.trim().split("\n").at(-1)),
      { result: "failed", message: "This copy of Kuvo is damaged. Download it again, then try again." }, verb);
    assert.equal(fs.existsSync(home), false, verb);
  }
});

function macInstallerRequest({ binary, env, release }, bundle, verb) {
  const home = path.join(env.HOME, ".kuvo-code");
  const install = ["install", `--${verb}`, "--root", ".kuvo-code", "--app", bundle];
  const args = binary.typescript
    ? ["--config=/dev/null", "--no-env-file", binary.file, ...install, "--release", release, "--engine", path.join(env.HOME, "engine")]
    : verb === "status" ? install : ["install-media", release, ".kuvo-code", bundle, ...(verb === "new" ? ["--start"] : [])];
  const run = spawnSync(binary.typescript ? typescriptRuntime() : binary.file, args, {
    cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
  });
  assert.ifError(run.error);
  return [run.status, JSON.parse(run.stdout)];
}

test("installer refuses future or unreadable making markers before acting", t => {
  const fixture = box(t);
  const { env, binary, release } = fixture;
  const home = path.join(env.HOME, ".kuvo-code");
  if (!binary.typescript) privateWindowsHome(home);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.making-fixture") : undefined;
  const ask = verb => {
    if (bundle && verb !== "media-status") return macInstallerRequest(fixture, bundle, verb);
    const install = ["install", `--${verb}`, "--root", ".kuvo-code"];
    const args = binary.typescript
      ? ["--config=/dev/null", "--no-env-file", binary.file, ...install]
      : verb === "media-status" ? ["install", "--status", "--root", ".kuvo-code", "--media", release, ...(bundle ? ["--app", bundle] : [])]
      : verb === "status" ? install : ["install-linux", verb === "shell-status" ? "status" : verb, release, ".kuvo-code"];
    const result = spawnSync(binary.typescript ? typescriptRuntime() : binary.file, args, {
      cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(result.error);
    assert.ok(result.stdout, result.stderr);
    return [result.status, JSON.parse(result.stdout)];
  };
  const inventory = () => fs.readdirSync(home, { recursive: true }).sort().map(relative => {
    const file = path.join(home, relative);
    return [relative, fs.statSync(file).isDirectory() ? null : digest(fs.readFileSync(file))];
  });
  const verbs = process.platform === "win32" ? ["status"] : ["status", "new", "move"];
  if (!binary.typescript) verbs.push("media-status", ...(process.platform === "linux" ? ["shell-status"] : []));
  for (const installed of [false, true]) {
    if (installed) {
      write(path.join(home, "box/kind"), "machine\n");
      write(path.join(home, process.platform === "win32" ? "bin/kuvo-box.exe" : "bin/kuvo-start"), "existing launcher");
      write(path.join(home, "workspace/notes"), "saved work");
    }
    for (const relative of ["updates/install/making", "updates/rehome/new"]) {
      const marker = path.join(home, relative);
      for (const bytes of ["1\n", '{"at":1}', '{"at":1,"formatVersion":0}', '{"at":1,"formatVersion":1}']) {
        write(marker, bytes);
        const [code, reply] = ask("status");
        assert.equal(code, 0, JSON.stringify(reply));
      }
      for (const [bytes, message] of [
        ['{"at":1,"formatVersion":2,"extra":{"keep":true}}', "Interrupted installation marker format version 2 is unsupported (this build writes 1)."],
        ['{"at":', "Interrupted installation marker isn't a JSON object."],
        ['{"formatVersion":1}', "The interrupted installation marker is unreadable."],
      ]) {
        write(marker, bytes);
        const before = inventory();
        for (const verb of verbs) {
          const [code, reply] = ask(verb);
          assert.equal(code, 1, `${relative} ${verb}: ${JSON.stringify(reply)}`);
          assert.deepEqual(reply, { result: "refused", message });
          assert.deepEqual(inventory(), before);
        }
      }
      fs.unlinkSync(marker);
    }
  }
});

test("installer checks the selected installed receipt before judging or staging", t => {
  const fixture = box(t);
  const { env, binary, release } = fixture;
  env.HOME = env.USERPROFILE = fs.realpathSync(env.HOME);
  const home = path.join(env.HOME, ".kuvo-code");
  if (!binary.typescript) privateWindowsHome(home);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.receipt-fixture") : undefined;
  const ask = verb => {
    if (bundle && verb !== "media-status") return macInstallerRequest(fixture, bundle, verb);
    const args = binary.typescript ? ["--config=/dev/null", "--no-env-file", binary.file, "install", `--${verb}`, "--root", ".kuvo-code"]
      : verb === "media-status" ? ["install", "--status", "--root", ".kuvo-code", "--media", release, ...(bundle ? ["--app", bundle] : [])]
      : verb === "status" ? ["install", "--status", "--root", ".kuvo-code"] : ["install-linux", verb === "shell-status" ? "status" : verb, release, ".kuvo-code"];
    const result = spawnSync(binary.typescript ? typescriptRuntime() : binary.file, args, { cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000 });
    assert.ifError(result.error);
    assert.ok(result.stdout, result.stderr);
    return [result.status, JSON.parse(result.stdout)];
  };
  const primary = path.join(home, "bin/.installed.json"), legacy = path.join(home, "updates/installed.json");
  const verbs = process.platform === "win32" ? ["status"] : ["status", "new", "move"];
  if (!binary.typescript) verbs.push("media-status", ...(process.platform === "linux" ? ["shell-status"] : []));
  for (const file of [legacy, primary]) {
    for (const bytes of ['{}', '{"formatVersion":0}', '{"formatVersion":1}']) {
      write(file, bytes);
      assert.equal(ask("status")[0], 0);
    }
    for (const [bytes, message] of [['{"formatVersion":2,"extra":{"keep":true}}', "Installed Box receipt format version 2 is unsupported (this build writes 1)."], ['{', `Kuvo cannot read ${file}; its bytes were kept.`], ['[]', `Kuvo cannot read ${file}; its bytes were kept.`]]) {
      write(file, bytes);
      for (const verb of verbs) {
        assert.deepEqual(ask(verb), [1, { result: "refused", message }]);
        assert.equal(fs.readFileSync(file, "utf8"), bytes);
        assert.equal(fs.existsSync(path.join(home, "active-release")), false);
      }
    }
    fs.unlinkSync(file);
  }
  write(legacy, '{"formatVersion":2}');
  write(primary, '{"formatVersion":1}');
  assert.equal(ask("status")[0], 0, "the selected receipt wins over legacy");
  assert.equal(fs.readFileSync(legacy, "utf8"), '{"formatVersion":2}');
  if (!binary.typescript) {
    const selected = "versions/0.8.0-111111111111/bin";
    write(path.join(home, "active-release"), selected);
    write(path.join(home, selected, ".installed.json"), '{"formatVersion":2}');
    assert.deepEqual(ask("status"), [1, { result: "refused", message: "Installed Box receipt format version 2 is unsupported (this build writes 1)." }]);
  }
});

// Directory identity is read from the same native metadata as the wipe journal.
function wipeDirectoryIdentity(folder) {
  if (process.platform !== "win32") {
    const { dev, ino } = fs.lstatSync(folder, { bigint: true });
    return `${dev}:${ino}`;
  }
  const script = `
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class FixtureDirectoryId {
  [StructLayout(LayoutKind.Sequential)] public struct Id { public ulong Volume, Low, High; }
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  public static extern SafeFileHandle CreateFile(string p, uint a, uint s, IntPtr x, uint d, uint f, IntPtr t);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool GetFileInformationByHandleEx(SafeFileHandle h, int c, out Id i, uint n);
  public static string Read(string p) {
    using (var h = CreateFile(p, 0x80, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero)) {
      Id i; if (h.IsInvalid || !GetFileInformationByHandleEx(h, 18, out i, 24)) throw new System.ComponentModel.Win32Exception();
      return i.Volume + ":" + i.Low + ":" + i.High;
    }
  }
}

'@
    [FixtureDirectoryId]::Read($env:KUVO_FIXTURE_DIRECTORY)
  `;
  const result = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(script, "utf16le").toString("base64")], {
    env: { ...process.env, KUVO_FIXTURE_DIRECTORY: folder }, encoding: "utf8", timeout: 15000,
  });
  assert.equal(result.status, 0, result.error?.message ?? result.stderr);
  const [volume, low, high] = result.stdout.trim().split(":");
  return `${volume}:${BigInt(low) + (BigInt(high) << 64n)}`;
}

function completedWipeReceipt(profile) {
  const receipts = path.join(profile, ".kuvo-code-removal-receipts");
  const marker = path.join(receipts, "last-setup-wipe");
  const receipt = { setup: "set_" + Buffer.alloc(16, 15).toString("base64url"), operation: Buffer.alloc(16, 91).toString("base64url") };
  write(marker, JSON.stringify({ ...receipt, formatVersion: 1 }), { mode: 0o600 });
  fs.chmodSync(receipts, 0o700);
  return { marker, receipt };
}

test("installer resumes only the authorized detached wipe and offers reinstall", t => {
  const fixture = box(t);
  const { env, binary, release } = fixture;
  const home = path.join(env.HOME, ".kuvo-code");
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.wipe-fixture") : undefined;
  const ask = verb => {
    if (bundle) return macInstallerRequest(fixture, bundle, verb);
    const install = ["install", `--${verb}`, "--root", ".kuvo-code"];
    const args = binary.typescript
      ? ["--config=/dev/null", "--no-env-file", binary.file, ...install, "--release", release, "--engine", release]
      : verb === "status" ? install : ["install-linux", verb, release, ".kuvo-code"];
    const result = spawnSync(binary.typescript ? typescriptRuntime() : binary.file, args, {
      cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(result.error);
    assert.ok(result.stdout, result.stderr);
    return [result.status, JSON.parse(result.stdout)];
  };
  const setup = "set_" + Buffer.alloc(16, 15).toString("base64url"), operation = Buffer.alloc(16, 91).toString("base64url");
  const receipts = path.join(env.HOME, ".kuvo-code-removal-receipts");
  const marker = path.join(receipts, "last-setup-wipe"), detached = path.join(receipts, `erase-${operation}`);
  if (!binary.typescript) { privateWindowsHome(receipts); privateWindowsHome(home); }
  const old = path.join(detached, "data/old.txt"), replacement = path.join(home, "desktop/marker");
  write(old, "the old installation"); write(replacement, "keep for reinstall");
  fs.chmodSync(receipts, 0o700);
  const oldId = wipeDirectoryIdentity(detached), newId = wipeDirectoryIdentity(home);
  const keep = (source, phase = "erasing") => {
    write(marker, JSON.stringify({ setup, operation, phase, source, formatVersion: 1 }), { mode: 0o600 });
    fs.chmodSync(marker, 0o600);
  };
  const waits = () => {
    const [code, answer] = ask("status");
    assert.equal(code, 0);
    assert.deepEqual([answer.verdict, answer.verb, answer.offer, answer.message], ["waits", null, undefined, "This computer’s wipe hasn’t finished."]);
    assert.equal(fs.readFileSync(old, "utf8"), "the old installation");
    assert.equal(fs.readFileSync(replacement, "utf8"), "keep for reinstall");
  };
  const unapproved = path.join(home, "run/link.json");
  write(unapproved, JSON.stringify({ setup: { id: setup, role: "primary" }, localWipe: { setup, operation } }), { mode: 0o600 });
  waits();
  assert.equal(fs.existsSync(marker), false, "a marker without committed authority must not erase anything");
  fs.unlinkSync(unapproved);
  keep(newId); // The recorded inode is not the retired directory: refuse to erase.
  waits();
  keep(oldId);
  const lock = path.join(env.HOME, ".kuvo-code-wipe.lock");
  write(path.join(lock, `owner-${process.pid}-${"a".repeat(16)}`), "");
  waits();
  if (process.platform !== "win32") {
    const [code, answer] = ask("new");
    assert.equal(code, 4);
    assert.deepEqual([answer.result, answer.verdict, answer.message], ["waits", "waits", "This computer’s wipe hasn’t finished."]);
  }
  fs.rmSync(lock, { recursive: true });
  // The future maker must be refused before the status is allowed to resume a wipe.
  const making = path.join(home, "updates/install/making");
  write(making, '{"at":1,"formatVersion":2}');
  const [refused, answer] = ask("status");
  assert.equal(refused, 1);
  assert.equal(answer.result, "refused");
  assert.ok(fs.existsSync(old));
  fs.unlinkSync(making);
  for (const phase of ["erasing", "detached"]) {
    // Both journal checkpoints are resumable, including a crash after the rename.
    if (!fs.existsSync(detached)) { write(old, "the old installation"); keep(wipeDirectoryIdentity(detached), phase); }
    const [code, reply] = ask("status");
    assert.equal(code, 0);
    assert.deepEqual([reply.verdict, reply.verb, reply.offer, reply.wipeReceipt], ["fresh", null, "reinstall-local", { setup, operation }]);
    assert.equal(fs.existsSync(detached), false);
    assert.deepEqual(readJSON(marker), { setup, operation, formatVersion: 1 });
    assert.equal(fs.readFileSync(replacement, "utf8"), "keep for reinstall");
  }
  assert.deepEqual(ask("status")[1].wipeReceipt, { setup, operation });
});

test("installer completes the real standalone wipe after its owner stops", { timeout: 60000 }, async t => {
  const fixture = box(t);
  const { env, binary } = fixture;
  if (binary.typescript) return t.skip("The native signed standalone removal receipt is the carried authority.");
  const home = path.join(env.HOME, ".kuvo-code");
  privateWindowsHome(home);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.wipe-owner-fixture") : undefined;
  const ask = () => {
    if (bundle) return macInstallerRequest(fixture, bundle, "status");
    const result = spawnSync(binary.file, ["install", "--status", "--root", ".kuvo-code"], {
      cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(result.error);
    return [result.status, JSON.parse(result.stdout)];
  };
  const data = path.join(home, "data/old-work"), outside = path.join(env.HOME, "outside");
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "run/link.json"), '{"name":"Last computer","phones":[]}');
  write(data, "old work"); write(outside, "not part of the installation");
  const relay = await localRelay();
  const resident = startBox({ binary, home, env, relay });
  try {
    const record = await resident.ready();
    const before = (await request(record, "GET", "kuvo/setup")).json;
    const operation = Buffer.alloc(16, 93).toString("base64url");
    const lock = path.join(env.HOME, ".kuvo-code-wipe.lock");
    write(path.join(lock, `owner-${process.pid}-${"b".repeat(16)}`), "");
    const response = await request(record, "POST", `kuvo/computers/${before.you.key}/unlink`, { operation }, { "x-kuvo-from": "mac" });
    assert.equal(response.status, 200, response.text);
    assert.equal(response.json.removal.state, "wipe-pending");
    await resident.exited;
    const receiptFolder = path.join(env.HOME, ".kuvo-code-removal-receipts");
    const marker = path.join(receiptFolder, "last-setup-wipe");
    if (process.platform === "win32") {
      // The resident's own eraser waits for its exact parent, then sees our lock.
      const exe = path.join(receiptFolder, `eraser-${resident.child.pid}`, "kuvo-box.exe");
      const script = `@(Get-CimInstance Win32_Process -Filter "Name='kuvo-box.exe'" | Where-Object ExecutablePath -eq $env:KUVO_FIXTURE_ERASER).Count`;
      await until(() => {
        const result = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], {
          env: { ...env, KUVO_FIXTURE_ERASER: exe }, encoding: "utf8", timeout: 10000,
        });
        return result.status === 0 && result.stdout.trim() === "0";
      }, "the resident's own eraser should exit while the receipt lock is held", 20000, 100);
    }
    const [waiting, held] = ask();
    assert.equal(waiting, 0);
    assert.deepEqual([held.verdict, held.verb, held.offer], ["waits", null, undefined]);
    assert.equal(fs.readFileSync(data, "utf8"), "old work");
    assert.equal(fs.existsSync(marker), false);
    fs.rmSync(lock, { recursive: true });
    const [code, after] = ask();
    assert.equal(code, 0);
    assert.deepEqual([after.verdict, after.verb, after.offer, after.wipeReceipt], ["fresh", null, "reinstall-local", { setup: before.setup, operation }]);
    assert.equal(fs.existsSync(home), false);
    assert.deepEqual(readJSON(marker), { setup: before.setup, operation, formatVersion: 1 });
    assert.equal(fs.readFileSync(outside, "utf8"), "not part of the installation");
  } finally { await resident.stop(); await relay.close(); }
});

test("the Mac installer offers a move when the earlier app still has work", t => {
  if (process.platform !== "darwin") return t.skip("Uses the earlier Mac app's home.");
  const fixture = box(t);
  const { env } = fixture;
  const identifier = "run.kuvo.code.earlier-fixture";
  const bundle = macInstallerBundle(env.HOME, identifier);
  const earlier = path.join(env.HOME, "Library/Application Support", identifier);
  const notes = path.join(earlier, "Chats/c1/notes.md");
  write(notes, "an earlier conversation");
  for (const verdict of ["app-07", "app-box"]) {
    if (verdict === "app-box") write(path.join(earlier, "box/run/keeper.json"), "{}");
    const [code, status] = macInstallerRequest(fixture, bundle, "status");
    assert.equal(code, 0);
    assert.equal(status.verdict, verdict);
    assert.equal(status.verb, "move");
    assert.deepEqual(macInstallerRequest(fixture, bundle, "new"), [1, {
      result: "refused", verdict, status: status.status,
      message: "Kuvo Code has your sessions and settings on this Mac already: they move into their new place instead.",
    }]);
    assert.equal(fs.readFileSync(notes, "utf8"), "an earlier conversation");
    assert.equal(fs.existsSync(path.join(env.HOME, ".kuvo-code")), false);
  }
});

test("the Mac installer keeps an existing machine in place", t => {
  if (process.platform !== "darwin") return t.skip("Uses a Mac machine installation.");
  const fixture = box(t);
  const { env } = fixture;
  const bundle = macInstallerBundle(env.HOME, "run.kuvo.code.machine-fixture");
  const home = path.join(env.HOME, ".kuvo-code");
  const keeper = "#!/bin/sh\nexit 64\n";
  write(path.join(home, "box/kind"), "machine\n");
  write(path.join(home, "bin/kuvo-start"), keeper, { mode: 0o700 });
  write(path.join(home, "workspace/notes"), "machine work");
  const [code, status] = macInstallerRequest(fixture, bundle, "status");
  assert.equal(code, 0);
  assert.equal(status.verdict, "machine");
  assert.equal(status.verb, null);
  const messages = {
    move: "This Mac is set up as one of your machines already: Kuvo uses what's here.",
    new: "This computer is set up as one of your machines already: Kuvo uses what's here.",
  };
  for (const [verb, message] of Object.entries(messages)) {
    assert.deepEqual(macInstallerRequest(fixture, bundle, verb), [1, {
      result: "refused", verdict: "machine", status: status.status, message,
    }]);
  }
  assert.equal(fs.readFileSync(path.join(home, "bin/kuvo-start"), "utf8"), keeper);
  assert.equal(fs.readFileSync(path.join(home, "workspace/notes"), "utf8"), "machine work");
  assert.deepEqual(fs.readdirSync(home).sort(), ["bin", "box", "workspace"]);
});

test("the Mac installer leaves a fresh home alone when asked to move", t => {
  if (process.platform !== "darwin") return t.skip("Uses the Mac move action.");
  const fixture = box(t);
  const home = path.join(fixture.env.HOME, ".kuvo-code");
  const bundle = macInstallerBundle(fixture.env.HOME, "run.kuvo.code.fresh-fixture");
  const [code, status] = macInstallerRequest(fixture, bundle, "status");
  assert.equal(code, 0);
  assert.deepEqual([status.verdict, status.verb], ["fresh", "new"]);
  assert.deepEqual(macInstallerRequest(fixture, bundle, "move"), [1, {
    result: "refused", verdict: "fresh", status: status.status,
    message: "There's nothing of an earlier Kuvo Code's on this Mac to move.",
  }]);
  assert.equal(fs.existsSync(home), false);
});

test("the Mac installer keeps a home whose sessions were moved back", t => {
  if (process.platform !== "darwin") return t.skip("Uses the Mac move record.");
  const fixture = box(t);
  const home = path.join(fixture.env.HOME, ".kuvo-code");
  const bundle = macInstallerBundle(fixture.env.HOME, "run.kuvo.code.moved-back-fixture");
  const record = path.join(home, "updates/rehome/state.json");
  const saved = '{"state":"back","way":"back","movedBack":true}';
  write(record, saved);
  const [code, status] = macInstallerRequest(fixture, bundle, "status");
  assert.equal(code, 0);
  assert.deepEqual([status.verdict, status.verb], ["back", null]);
  for (const verb of ["move", "new"]) {
    assert.deepEqual(macInstallerRequest(fixture, bundle, verb), [1, {
      result: "refused", verdict: "back", status: status.status,
      message: "Kuvo Code's sessions on this Mac were moved back: they move again when you ask.",
    }]);
  }
  assert.equal(fs.readFileSync(record, "utf8"), saved);
  assert.deepEqual(fs.readdirSync(path.join(home, "updates")), ["rehome"]);
});

test("the Mac installer keeps a saved move when asked for new setup", t => {
  if (process.platform !== "darwin") return t.skip("Uses the Mac move journal.");
  const fixture = box(t);
  const home = path.join(fixture.env.HOME, ".kuvo-code");
  const bundle = macInstallerBundle(fixture.env.HOME, "run.kuvo.code.saved-move-fixture");
  const journal = path.join(home, "updates/rehome/journal.json");
  const cases = [
    ["clone", "moving", "Kuvo is moving your sessions to their new place on this Mac: that's finished first."],
    ["clear", "stuck", "Kuvo was moving your sessions to their new place on this Mac and stopped part way: that's finished first."],
  ];
  for (const [step, verdict, message] of cases) {
    const saved = JSON.stringify({ v: 1, way: "move", began: 1, step,
      from: path.join(fixture.env.HOME, "earlier"), to: home, placements: [], clearing: [] });
    write(journal, saved);
    const [code, status] = macInstallerRequest(fixture, bundle, "status");
    assert.equal(code, 0);
    assert.deepEqual([status.verdict, status.verb, status.status.step], [verdict, "move", step]);
    assert.deepEqual(macInstallerRequest(fixture, bundle, "new"), [1, {
      result: "refused", verdict, status: status.status, message,
    }]);
    assert.equal(fs.readFileSync(journal, "utf8"), saved);
    assert.deepEqual(fs.readdirSync(path.join(home, "updates")), ["rehome"]);
  }
});

test("the Mac installer leaves an unreadable move journal untouched", t => {
  if (process.platform !== "darwin") return t.skip("Uses a Mac move journal.");
  const fixture = box(t);
  const { env, body, key, release } = fixture;
  const home = path.join(env.HOME, ".kuvo-code");
  const bundle = macInstallerBundle(env.HOME, "run.kuvo.code.bad-journal-fixture");
  const journal = path.join(home, "updates/rehome/journal.json");
  write(journal, "{");
  write(path.join(release, "box.tar.gz"), "pack");
  write(path.join(release, "boxes.json"), encode(envelope({
    ...body, launch: "rust", packs: { [target]: body.pack },
  }, key)));
  env.KUVO_TEST_RELEASE_KEY = key.key;
  const expected = macInstallerRequest(fixture, bundle, "status");
  assert.equal(expected[0], 1);
  assert.equal(expected[1].result, "refused");
  assert.match(expected[1].message, /can't tell how far it got/);
  for (const verb of ["move", "new"]) assert.deepEqual(macInstallerRequest(fixture, bundle, verb), expected);
  assert.equal(fs.readFileSync(journal, "utf8"), "{");
  assert.deepEqual(fs.readdirSync(path.join(home, "updates")), ["rehome"]);
});

test("the Mac installer offers to start a loaded Helper that has stopped", t => {
  if (process.platform !== "darwin") return t.skip("Uses the Mac Helper registration.");
  const fixture = box(t);
  const { env } = fixture;
  env.HOME = fs.realpathSync(env.HOME);
  const home = path.join(env.HOME, ".kuvo-code");
  const bundle = macInstallerBundle(env.HOME, "run.kuvo.code.helper-status-fixture");
  const tools = path.join(env.HOME, "launch-fixture");
  env.KUVO_TEST_UNINSTALL_TOOLS = tools;
  const helper = path.join(home, "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper");
  write(path.join(home, "box/kind"), "mac\n");
  write(path.join(home, "bin/kuvo-box"), "");
  write(helper, "");
  const job = path.join(env.HOME, "Library/LaunchAgents/run.kuvo.code.machine.plist");
  const contents = `<plist><array><string>${helper}</string></array></plist>`;
  write(job, contents);
  write(path.join(tools, "launchctl"), `#!/bin/sh
[ "$1" = print ] || exit 64
cat "$KUVO_TEST_UNINSTALL_TOOLS/print-state"
`, { mode: 0o700 });
  for (const [state, verb] of [["state = running", null], ["state = waiting", "new"], ["service = job", null]]) {
    write(path.join(tools, "print-state"), state + "\n");
    const [code, status] = macInstallerRequest(fixture, bundle, "status");
    assert.equal(code, 0);
    assert.deepEqual([status.verdict, status.verb], ["ours", verb]);
  }
  write(path.join(tools, "print-state"), "state = running\n");
  write(path.join(home, "run/paused"), "");
  const [code, status] = macInstallerRequest(fixture, bundle, "status");
  assert.equal(code, 0);
  assert.deepEqual([status.verdict, status.verb], ["ours", "new"]);
  assert.equal(fs.readFileSync(job, "utf8"), contents);
  assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
});

test("the Mac installer waits for a live move", async t => {
  if (process.platform !== "darwin") return t.skip("Uses the Mac move lock.");
  const fixture = box(t);
  const { env } = fixture;
  const bundle = macInstallerBundle(env.HOME, "run.kuvo.code.wait-fixture");
  const home = path.join(env.HOME, ".kuvo-code");
  const lock = path.join(home, "updates/rehome/lock/pid");
  const holder = launch(process.execPath, ["-e", "console.log('ready');process.stdin.resume()", "rehome"], env, env.HOME, "pipe");
  const ask = verb => macInstallerRequest(fixture, bundle, verb);
  try {
    await once(holder.child.stdout, "data");
    write(lock, String(holder.child.pid));
    const [code, status] = ask("status");
    assert.equal(code, 0);
    assert.equal(status.verdict, "waits");
    assert.equal(status.verb, null);
    for (const verb of ["move", "new"]) {
      assert.deepEqual(ask(verb), [4, {
        result: "waits", verdict: "waits", message: "Another move is under way.", status: status.status,
      }]);
    }
    assert.equal(fs.readFileSync(lock, "utf8"), String(holder.child.pid));
    assert.deepEqual(fs.readdirSync(path.join(home, "updates")), ["rehome"]);
  } finally {
    await holder.stop();
  }
  const [code, status] = ask("status");
  assert.equal(code, 0);
  assert.equal(status.verdict, "fresh");
  assert.equal(status.verb, "new");
});

test("kuvo-install creates a new Mac home and moves the released homes", { timeout: 420000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript || process.platform !== "darwin") {
    return t.skip("The released Mac installer fixture needs the Rust Mac bootstrap and APFS.");
  }
  const { generateRelease } = await import("./compat/generate.mjs");
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const environment = isolatedEnv(root);
  const key = keypair();
  for (const tag of ["v0.7.2", "v0.8.0-beta.1"]) {
    const start = performance.now();
    const fixture = path.join(root, tag);
    await generateRelease(tag, fixture);
    t.diagnostic(`${tag} golden home generated in ${Math.round(performance.now() - start)} ms`);
    const app = readJSON(path.join(fixture, "app-world.json"));
    const media = path.join(fixture, "media");
    const tree = path.join(media, "files");
    fs.cpSync(app.release, tree, { recursive: true, preserveTimestamps: true });
    const version = "0.8.0";
    const pin = readJSON(path.join(tree, "box.json")).engine;
    const helper = "bin/Kuvo Helper.app";
    const helperPath = "Contents/MacOS/Kuvo Helper";
    const manifest = readJSON(path.join(tree, "box.json"));
    const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8")
      .replaceAll("@ENGINE@", pin);
    const setsid = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url));
    write(path.join(tree, "bin/kuvo-start"), starter, { mode: 0o700 });
    write(path.join(tree, "bin/kuvo-setsid"), setsid, { mode: 0o700 });
    write(path.join(tree, "bin/kuvo-box"), fs.readFileSync(binary.file), { mode: 0o700 });
    write(path.join(tree, "bin/box-version"), version + "\n");
    manifest.files["bin/kuvo-start"] = digest(starter);
    manifest.files["bin/kuvo-setsid"] = digest(setsid);
    manifest.files["bin/kuvo-box"] = digest(fs.readFileSync(path.join(tree, "bin/kuvo-box")));
    manifest.files["bin/box-version"] = digest(version + "\n");
    manifest.bundles = { [helper]: { [helperPath]: digest(fs.readFileSync(path.join(tree, helper, helperPath))) } };
    write(path.join(tree, "box.json"), encode({ ...manifest, kuvo: "box/1", version, launch: "rust" }));

    const engine = fs.readFileSync(path.join(app.engine, pin, "opencode"), "utf8")
      .replace("#!/bin/sh\n", `#!/bin/sh\nif [ "$1" = --version ]; then echo ${pin}; exit 0; fi\n`);
    const feed = await engineFeed(t, media, engine);
    const archive = path.join(media, "move.tar");
    const packed = spawnSync("tar", ["cf", archive, "-C", tree, "box.json", "bin", "config"], { encoding: "utf8", timeout: 90000 });
    assert.equal(packed.status, 0, packed.stderr);
    const bytes = gzipSync(fs.readFileSync(archive), { level: 1 });
    write(path.join(media, "move.tar.gz"), bytes);
    const pack = { url: "https://example.invalid/move.tar.gz", sha256: digest(bytes) };
    const machine = process.arch === "arm64" ? "aarch64" : "x86_64";
    write(path.join(media, "boxes.json"), encode(envelope({
      kuvo: "box/1", version, engine: pin, launch: "rust",
      pack, packs: { [target]: pack }, darwin: { [machine]: feed.build },
    }, key)));
    fs.copyFileSync(fileURLToPath(new URL("../../box/resources/install/kuvo-install", import.meta.url)), path.join(media, "kuvo-install"));
    fs.copyFileSync(binary.file, path.join(media, "kuvo-install-bin"));

    const tools = path.join(app.home, "launch-fixture");
    const logs = path.join(tools, "calls");
    const registration = path.join(tools, "registered");
    write(path.join(tools, "launchctl"), `#!/bin/sh
printf '%s\\n' "$1" >> "$KUVO_TEST_UNINSTALL_TOOLS/calls"
registered="$KUVO_TEST_UNINSTALL_TOOLS/registered"
case "$1" in
  print | kickstart) [ -f "$registered" ] ;;
  bootstrap) [ -f "$3" ] && touch "$registered" ;;
  *) exit 1 ;;
esac
`, { mode: 0o700 });
    const original = fs.readFileSync(path.join(app.S, "Chats/c1/notes.md"), "utf8");
    const installArgs = (verb, extra = []) => [path.join(media, "kuvo-install"), verb, "--app", app.bundle, ...extra];
    const installEnv = (account, launchTools) => ({
      ...environment, HOME: account, TMPDIR: path.join(account, "tmp"),
      PATH: `${launchTools}${path.delimiter}${environment.PATH}`,
      KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_UNINSTALL_TOOLS: launchTools,
    });
    const install = (verb, account = app.home, launchTools = tools, extra = []) => spawnSync("/bin/sh", installArgs(verb, extra), {
      cwd: account, env: installEnv(account, launchTools), encoding: "utf8", timeout: 150000,
    });
    const installedRelease = home => {
      const selected = fs.readlinkSync(path.join(home, "bin"));
      assert.equal(selected, `versions/${version}-${pack.sha256.slice(0, 12)}/bin`);
      const release = path.join(home, selected, "..");
      assert.equal(readJSON(path.join(release, "box.json")).launch, "rust");
      assert.deepEqual(readJSON(path.join(release, "boxes.json")), readJSON(path.join(media, "boxes.json")));
      // As complete as an update's: its machines take this pack from it.
      assert.deepEqual(fs.readFileSync(path.join(release, "pack")), bytes);
    };
    if (tag === "v0.7.2") {
      const fresh = path.join(root, "fresh");
      const freshTools = path.join(fresh, "launch-fixture");
      fs.mkdirSync(path.join(fresh, "tmp"), { recursive: true });
      fs.cpSync(tools, freshTools, { recursive: true });
      const starts = performance.now();
      const futureHome = path.join(fresh, ".kuvo-code");
      damagedInstallerStatus(verb => install(verb, fresh, freshTools), media, futureHome);
      fileEngineInstallerStatus(verb => install(verb, fresh, freshTools), media, futureHome, key);
      engineDownloadInstallerStatus(verb => install(verb, fresh, freshTools), futureHome, feed);
      await concurrentInstallStatus(
        () => launch("/bin/sh", installArgs("status"), installEnv(fresh, freshTools), fresh, "pipe"), futureHome,
      );
      const status = install("status", fresh, freshTools);
      assert.equal(status.status, 0, status.stderr);
      assert.equal(JSON.parse(status.stdout).verb, "new");
      const old = completedWipeReceipt(fresh);
      const offer = install("status", fresh, freshTools);
      assert.equal(offer.status, 0, offer.stderr);
      const { verdict, verb, offer: reinstall, wipeReceipt } = JSON.parse(offer.stdout);
      assert.deepEqual({ verdict, verb, reinstall, wipeReceipt }, { verdict: "fresh", verb: null, reinstall: "reinstall-local", wipeReceipt: old.receipt });
      const made = install("new", fresh, freshTools);
      assert.equal(made.status, 0, made.error?.message ?? made.stdout + made.stderr);
      const answer = JSON.parse(made.stdout.trim().split("\n").at(-1));
      assert.equal(answer.result, "done");
      assert.equal(answer.started, true);
      assert.equal(fs.existsSync(old.marker), false);
      const home = path.join(fresh, ".kuvo-code");
      assert.equal(readJSON(path.join(home, "box.json")).launch, "rust");
      installedRelease(home);
      assert.equal(readJSON(path.join(home, "folder-version.json")).version, 23);
      assert.equal(fs.existsSync(path.join(home, "updates/install")), false);
      assert.equal(fs.readFileSync(path.join(freshTools, "calls"), "utf8"), "print\nbootstrap\n");
      assert.deepEqual(fs.readdirSync(path.join(fresh, "tmp")), []);
      t.diagnostic(`fresh signed Mac media installed and started in ${Math.round(performance.now() - starts)} ms`);

      const interrupted = path.join(root, "interrupted");
      const interruptedTools = path.join(interrupted, "launch-fixture");
      const unfinished = path.join(interrupted, ".kuvo-code");
      fs.mkdirSync(path.join(interrupted, "tmp"), { recursive: true });
      fs.cpSync(tools, interruptedTools, { recursive: true });
      write(path.join(unfinished, "updates/rehome/new"), "1\n");
      write(path.join(unfinished, "bin/kuvo-link.js"), "// half of the earlier install");
      write(path.join(unfinished, "bin.new/kuvo-start"), "half");
      write(path.join(unfinished, "updates/install/release.new/bin/kuvo-link.js"), "half");
      write(path.join(unfinished, "updates/install/engine/.fetch.1/engine.tgz"), "half");
      const before = install("status", interrupted, interruptedTools);
      assert.equal(before.status, 0, before.error?.message ?? before.stdout + before.stderr);
      assert.equal(JSON.parse(before.stdout).verdict, "fresh");
      const resumed = install("new", interrupted, interruptedTools);
      assert.equal(resumed.status, 0, resumed.error?.message ?? resumed.stdout + resumed.stderr);
      const resumedAnswer = JSON.parse(resumed.stdout);
      assert.deepEqual([resumedAnswer.result, resumedAnswer.verdict, resumedAnswer.started], ["done", "ours", true]);
      assert.equal(typeof resumedAnswer.setAside, "string", "the reply should name the saved earlier files");
      assert.equal(path.dirname(resumedAnswer.setAside), path.join(unfinished, "trash"));
      assert.match(path.basename(resumedAnswer.setAside), /^earlier-box-/);
      assert.equal(fs.readFileSync(path.join(resumedAnswer.setAside, "bin/kuvo-link.js"), "utf8"), "// half of the earlier install");
      for (const old of ["bin.new", "updates/install", "updates/rehome/new"]) {
        assert.equal(fs.existsSync(path.join(unfinished, old)), false, old);
      }
      installedRelease(unfinished);
      assert.equal(fs.readFileSync(path.join(interruptedTools, "calls"), "utf8"), "print\nbootstrap\n");
    }
    const verdict = install("status");
    assert.equal(verdict.status, 0, verdict.error?.message ?? verdict.stdout + verdict.stderr);
    assert.equal(JSON.parse(verdict.stdout).verb, "move");
    const moving = performance.now();
    const ran = install("move");
    assert.equal(ran.status, 0, ran.error?.message ?? ran.stdout + ran.stderr);
    const lines = ran.stdout.trim().split("\n").map(line => JSON.parse(line));
    const result = lines.pop();
    assert.equal(result.result, "done");
    assert.equal(result.started, true, ran.stderr);
    assert.equal(lines[0]?.step, "plan");
    assert.ok(lines.some(line => line.step === "database"));
    assert.ok(lines.every((line, i) => !i || line.index > lines[i - 1].index));
    assert.equal(readJSON(path.join(app.K, "box.json")).launch, "rust");
    installedRelease(app.K);
    assert.equal(readJSON(path.join(app.K, "folder-version.json")).version, 23);
    assert.equal(fs.readFileSync(path.join(app.S, "Chats/c1/notes.md"), "utf8"), original);
    assert.ok(fs.statSync(path.join(app.K, "bin/kuvo-box")).isFile());
    assert.equal(fs.readFileSync(logs, "utf8"), "print\nbootstrap\n");
    const plist = path.join(app.home, "Library/LaunchAgents/run.kuvo.code.machine.plist");
    assert.ok(fs.readFileSync(plist, "utf8").includes(path.join(app.K, "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper")));
    t.diagnostic(`${tag} installer moved the home in ${Math.round(performance.now() - moving)} ms`);

    const restarting = performance.now();
    fs.rmSync(registration);
    const missing = install("status");
    assert.equal(missing.status, 0, missing.stderr);
    assert.equal(JSON.parse(missing.stdout).verb, "new");
    const restarted = install("new");
    assert.equal(restarted.status, 0, restarted.stderr);
    assert.equal(JSON.parse(restarted.stdout).started, true);
    assert.ok(fs.existsSync(registration));
    assert.equal(fs.readFileSync(logs, "utf8"), "print\nbootstrap\nprint\nprint\nbootstrap\nkickstart\n");
    t.diagnostic(`${tag} relaunched its Helper in ${Math.round(performance.now() - restarting)} ms`);

    // The old app was closed throughout. Start through the entry point its
    // replacement Helper uses, from the installation the signed media put down.
    const serving = performance.now();
    const homeEnv = { ...environment, HOME: app.home, TMPDIR: path.join(app.home, "tmp"),
      KUVO_HOME: app.K, KUVO_TEST_RELAY: "ws://127.0.0.1:1", KUVO_RELAY_URL: "ws://127.0.0.1:1" };
    const resident = launch("/bin/sh", [path.join(app.K, "bin/kuvo-start"), "serve", "--resident"], homeEnv, app.K);
    try {
      resident.child.stdin.write(JSON.stringify({ password: "installed-fixture", renews: true }) + "\n");
      const ready = await until(() => {
        if (resident.child.exitCode !== null || resident.child.signalCode !== null) throw new Error(resident.log());
        try {
          const record = readJSON(path.join(app.K, "run/serve.json"));
          return record.pid === resident.child.pid ? record : undefined;
        } catch { return undefined; }
      }, () => {
        const log = path.join(app.K, "run/serve.log");
        return `the installed keeper should start the Rust resident\n${fs.existsSync(log) ? fs.readFileSync(log, "utf8") : resident.log()}`;
      });
      const info = await request(ready, "GET", "kuvo/info");
      assert.equal(info.status, 200, info.text);
      assert.equal(ready.password, "installed-fixture");
      t.diagnostic(`${tag} installed keeper answered in ${Math.round(performance.now() - serving)} ms`);
    } finally {
      await resident.stop();
    }
    await checkReleasedMachine(t, { root, tag, fixture, environment, install, installedRelease });
  }
});

test("a TypeScript updater stages the signed Rust pack for its own target", t => {
  const { binary, home, release, key, body, update } = box(t);
  const rust = process.env.KUVO_CONFORMANCE_RUST_BIN;
  if (!binary.typescript || !rust || process.platform === "win32" || !target) {
    return t.skip("This transition needs the TypeScript updater and a native Rust executable.");
  }
  const source = path.join(release, "transition");
  const starter = fileURLToPath(new URL("../../box/resources/keeper/kuvo-start", import.meta.url));
  const keeper = fs.readFileSync(starter, "utf8").replaceAll("@ENGINE@", body.engine);
  const version = "0.8.0";
  const payload = {
    "bin/box-version": Buffer.from(version + "\n"),
    "bin/kuvo-start": Buffer.from(keeper),
    "bin/kuvo-box": fs.readFileSync(rust),
  };
  write(path.join(home, "bin/kuvo-start"), keeper, { mode: 0o700 });
  write(path.join(home, "engine", body.engine, "opencode"), '#!/bin/sh\n[ "$1" = --version ]\n', { mode: 0o700 });
  for (const [file, bytes] of Object.entries(payload)) write(path.join(source, file), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({
    kuvo: "box/1", version, engine: body.engine, launch: "rust",
    files: Object.fromEntries(Object.entries(payload).map(([file, bytes]) => [file, digest(bytes)])),
  }));
  const archive = path.join(release, "transition.tar");
  const packed = spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
  assert.equal(packed.status, 0, packed.stderr);
  const bytes = gzipSync(fs.readFileSync(archive), { level: 1 });
  const hash = digest(bytes);
  write(path.join(release, "transition.tar.gz"), bytes);
  const signed = envelope({
    ...body, version, launch: "rust",
    packs: { [target]: { url: "https://example.invalid/transition.tar.gz", sha256: hash } },
  }, key);
  if (process.env.KUVO_CONFORMANCE_DEPLOYED_TS_BIN) {
    const old = boxBinary(process.env.KUVO_CONFORMANCE_DEPLOYED_TS_BIN);
    assert.equal(old.typescript, true);
    assert.deepEqual(update(signed, "pack", old), { result: "failed", version, message: "no box.json" });
  }
  assert.deepEqual(update(signed), { result: "waiting", version });
  const prepared = path.join(home, "versions", `${version}-${hash.slice(0, 12)}`);
  assert.equal(readJSON(path.join(prepared, "box.json")).launch, "rust");
  assert.deepEqual(readJSON(path.join(home, "run/fleet-ready.json")), { version, sha256: hash });
  assert.equal(fs.readFileSync(path.join(home, "bin/box-version"), "utf8"), "0.8.0-beta.1\n");
});

// Add the test producer's part without racing the actual engine/agent background writers.
async function menuBackground(file, sessions) {
  const folder = path.dirname(file), lock = path.join(folder, ".background.lock");
  fs.mkdirSync(folder, { recursive: true });
  await until(() => {
    try { fs.mkdirSync(lock); return true; }
    catch (error) { if (error.code === "EEXIST") return false; throw error; }
  }, "the background writer's lock", 3000);
  const temporary = file + `.menu-fixture-${process.pid}`;
  try {
    const kept = fs.existsSync(file) ? readJSON(file) : {};
    write(temporary, encode({ ...kept, fixture: { folders: [], sessions } }));
    fs.renameSync(temporary, file);
  } finally {
    fs.rmSync(temporary, { force: true });
    fs.rmdirSync(lock);
  }
}

test("the Helper menu counts local turns, asks and background work and follows changes", { timeout: 45000 }, async t => {
  // (On the Rust box the conversations are the coding agents', on the scripted Grok: their turns
  // held, the ask one of its own.)
  const rust = !boxBinary().typescript;
  const { computer } = await bench(t, { agents: rust });
  const here = await computer("Helper menu facts");
  const now = Date.now();
  const work = Array.from({ length: 25 }, (_, n) => sessionOf({ id: `ses_work${n}`, title: `Work ${n}`, directory: here.home, updated: now - 100 + n }));
  const asking = sessionOf({ id: "ses_asking", title: "Choose\n next step", directory: here.home, updated: now });
  const finished = sessionOf({ id: "ses_finished", title: "Finished", directory: here.home });
  const archived = sessionOf({ id: "ses_archived", title: "Archived", directory: here.home, archived: true });
  const sub = sessionOf({ id: "ses_sub", title: "Subagent", directory: here.home, parent: work[0].id });
  here.engine.sessions.push(...work, asking, finished, archived, sub);
  for (const session of [...work, archived, sub]) here.engine.running.add(session.id);
  const bot = "bot_scout", folder = path.join(here.home, "bots", bot);
  const lead = sessionOf({ id: "ses_scout", directory: folder });
  here.engine.sessions.push(lead);
  asking.metadata = { kuvo: { startedBy: lead.id, line: [lead.id] } };
  work[24].metadata = { kuvo: { startedBy: lead.id, line: [lead.id], by: { bot } } };
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Scout" }));
  write(path.join(folder, "session"), lead.id);
  write(path.join(here.home, "run/work-queue/queues/usr_you.json"), JSON.stringify({ formatVersion: 1, items: [
    { id: "wqi_" + "a".repeat(20), title: "Needs you", status: "needs-you" },
  ] }));
  if (rust) {
    for (const each of [...work, asking, finished, archived, sub, lead]) {
      here.agents.seed(each.id, { title: each.title, directory: each.location.directory, created: each.time.created,
        updated: each.time.updated, parent: each.parentID, metadata: each.metadata, ...(each === asking && { permissions: askFirst }) });
    }
  }
  const resident = await here.start().ready();
  const read = async () => {
    const reply = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
  if (rust) {
    // (A subagent's turn is its parent's agent's to run: here it's only listed. The archived one
    // isn't written to.)
    for (const each of work) await here.agents.holdTurn(each.id);
    const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }];
    here.agents.script("Choose the next step.", [
      { update: { sessionUpdate: "tool_call", toolCallId: "call_helper", status: "pending", kind: "edit", title: "Edit plan.md", locations: [{ path: "plan.md" }], rawInput: {} } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: "call_helper" }, options }] },
    ]);
    const asked = await request(resident, "POST", `kuvo/agents/api/session/${asking.id}/prompt`, { id: "msg_helperAsk", text: "Choose the next step." }, { "x-kuvo-from": "app" });
    assert.equal(asked.status, 200, asked.text);
  } else {
    await until(() => here.engine.subscribers() > 0, "the resident to follow asks and sessions");
    const form = { id: "form_helper", sessionID: asking.id, title: "Choose next step", fields: [] };
    here.engine.forms.set(asking.id, [form]);
    here.engine.emit({ type: "form.created", data: { form } });
  }
  let last;
  const initial = await until(async () => {
    const facts = last = await read();
    return facts.working === 25 && facts.asking.some(row => row.id === asking.id) && facts.waiting.bots === 1 && facts;
  }, () => `the real session and ask facts: ${JSON.stringify({ ...last, sessions: last?.sessions?.length, computers: undefined })}`);
  assert.equal(initial.applies, false);
  assert.equal(initial.sessions.length, 20);
  assert.equal(initial.sessions[0].bot, "Scout");
  assert.deepEqual(initial.sessions.map(row => row.id), work.slice(5).reverse().map(row => row.id));
  assert.deepEqual(initial.waiting, (await request(resident, "GET", "kuvo/waiting")).json);
  assert.deepEqual(initial.waiting, { sessions: 1, bots: 1, queue: 1 });
  assert.equal(initial.asking[0].title, "Choose next step");
  assert.ok(initial.asking[0].asks);
  assert.equal(initial.busy, true);
  assert.equal(initial.background, 0);
  assert.equal(initial.computers[0].waiting, 1);
  assert.deepEqual(initial.computers[0].sessions, initial.sessions);
  assert.deepEqual(initial.computers[0].asking, initial.asking);
  // (The scripted Grok's account has its plan's rings.)
  assert.deepEqual(initial.rings.filter(ring => !rust || ring.service !== "grok"), []);
  assert.equal((await request(resident, "POST", "kuvo/box/at-work", {})).status, 405);
  const background = path.join(here.home, "run/work/background.json");
  const task = id => ({ tasks: [{ id, since: Date.now() }] });
  await menuBackground(background, {
    ses_backgroundOnly: task("task_finished"), [work[1].id]: task("task_alreadyCounted"),
    ses_expired: { tasks: [{ id: "task_expired", since: now - 7 * 3_600_000 }] },
  });
  const withBackground = await read();
  assert.equal(withBackground.background, 1);
  assert.equal(withBackground.working, 25, "the working session outside the first twenty is counted once");
  await menuBackground(background, {});
  const events = await openLine(resident, "", "kuvo/box/at-work/events", {}, 20_000);
  try {
    assert.equal(events.status, 200);
    assert.equal(events.type, "application/x-ndjson");
    const frames = events.frames();
    const first = (await frames.next()).value;
    assert.equal(first.working, 25);
    assert.equal(first.background, 0);
    if (rust) await here.agents.finishTurn(work[1].id);
    else {
      here.engine.running.delete(work[1].id);
      here.engine.emit({ type: "session.execution.succeeded", data: { sessionID: work[1].id } });
    }
    await until(async () => (await read()).working === 24, "the finished turn to leave the active list");
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.working !== 24);
    assert.equal(changed.value.background, 0);
    assert.equal(changed.value.busy, true);
    // A retained background task can outlive the session row.
    await menuBackground(background, { ses_backgroundOnly: task("task_background") });
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.background !== 1);
    assert.equal(changed.value.working, 24);
  } finally { events.close(); }
});

test("the Helper menu uses authenticated peer facts, and omits unknown and away counts", { timeout: 45000 }, async t => {
  // (On the Rust box the conversations are the coding agents', on the scripted Grok.)
  const rust = !boxBinary().typescript;
  const { computer, relay } = await bench(t, { agents: rust, presenceEvents: rust });
  const here = await computer("Helper peer facts");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  let peer = await releaseMailPeer(t, relay, main, 2);
  await releaseMailPeer(t, relay, main, 3);
  const local = sessionOf({ id: "ses_local", title: "Local work", directory: here.home });
  const bot = "bot_menu", folder = path.join(here.home, "bots", bot);
  const lead = sessionOf({ id: "ses_menulead", directory: folder });
  if (rust) for (const each of [local, lead]) here.agents.seed(each.id, { title: each.title, directory: each.location.directory });
  else here.engine.sessions.push(local, lead);
  write(path.join(folder, "bot.json"), encode({ kuvo: 1, id: bot, name: "Menu bot" }));
  write(path.join(folder, "session"), lead.id);
  if (!rust) here.engine.running.add(local.id);
  const resident = await here.start().ready();
  if (rust) await here.agents.holdTurn(local.id);
  await peer.ready();
  const menu = async () => {
    const answer = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const read = async () => (await menu()).computers;
  peer.announce({ version: "0.8.0" });
  const known = await until(async () => {
    const rows = await read();
    return rows.find(row => row.key === member.key)?.reach === "connected" && rows;
  }, "the older peer should be heard");
  assert.equal(known[0].key, main.key);
  assert.equal(known[0].here, true);
  assert.deepEqual(known.slice(1).map(row => row.key), [member.key, spare.key]);
  assert.equal(known[1].working, undefined);
  assert.equal(known[1].waiting, undefined);
  assert.deepEqual(known[1].sessions, []);
  assert.deepEqual(known[1].asking, []);
  assert.equal(known[2].reach, "connecting");
  peer.announce({ working: 2, atWork: [{ id: "ses_one", title: "Ship\n release" }, { id: "bad id" }], waiting: 12,
    asking: [{ id: "bad id" }, ...Array.from({ length: 11 }, (_, n) => ({ id: `ses_ask${n}`, title: `Ask ${n}`, asks: "asks\n a question" }))] });
  const told = await until(async () => (await read()).find(row => row.key === member.key && row.waiting === 12), "the peer should say its current facts");
  assert.equal(told.working, 2);
  assert.deepEqual(told.sessions, [{ id: "ses_one", title: "Ship release" }]);
  assert.equal(told.asking.length, 10);
  assert.deepEqual(told.asking[0], { id: "ses_ask0", title: "Ask 0", asks: "asks a question" });
  peer.activity([{ session: "ses_peerask", title: "Peer ask", state: "asking", line: [lead.id], bot }]);
  await until(async () => (await menu()).waiting.bots === 1, "the bot's delegated ask on its other computer");
  assert.deepEqual((await menu()).waiting, (await request(resident, "GET", "kuvo/waiting")).json);
  peer.activity([]);
  await until(async () => (await menu()).waiting.bots === 0, "the remote ask to clear");
  const announced = await peer.receiveComputer(facts => facts.working === 1 && facts.waiting === 0);
  if (rust) {
    assert.equal(announced.atWork[0].id, local.id);
    assert.equal(announced.atWork[0].title, "Local work");
    assert.equal(announced.atWork[0].agent, "Grok");
    assert.ok(Number.isFinite(announced.atWork[0].since));
  } else {
    assert.deepEqual(announced.atWork, [{ id: local.id, title: "Local work" }]);
  }
  assert.deepEqual(announced.asking, []);
  if (rust) peer.leave();
  else write(path.join(here.home, "run/peer-reach.json"), JSON.stringify({ [member.key]: Date.now() }));
  const away = await until(async () => (await read()).find(row => row.key === member.key && row.reach === "away"), "the peer should be found away");
  assert.equal(away.working, undefined);
  assert.equal(away.waiting, undefined);
  assert.deepEqual(away.sessions, []);
  assert.deepEqual(away.asking, []);
  if (rust) {
    const {computers, row} = await until(async () => {
      const computers = (await request(resident, "GET", "kuvo/computers")).json;
      const row = computers.computers.find(row => row.key === member.key);
      return row?.reach === "away" && {computers, row};
    }, "the Computers list must hear the relay departure");
    assert.ok(Number.isFinite(row.lastSeen));
    assert.equal(row.atWork[0].id, "ses_one");
    assert.equal(row.atWork[0].waiting, true);
    assert.ok(computers.setupUpdate.away.some(row => row.key === member.key));
  }
  write(path.join(here.home, "run/reach-again.json"), JSON.stringify({ [member.key]: Date.now() }));
  const connecting = await until(async () => (await read()).find(row => row.key === member.key && row.reach === "connecting"), "the active Connect request should be visible");
  assert.equal(connecting.working, undefined);
  if (rust) peer = await releaseMailPeer(t, relay, main, 2);
  peer.announce({ working: 1, atWork: [{ id: "ses_back" }], waiting: 0, asking: [] });
  const back = await until(async () => (await read()).find(row => row.key === member.key && row.working === 1 && row.reach === "connected"), "the returning peer should be heard");
  assert.deepEqual(back.sessions, [{ id: "ses_back" }]);
  assert.equal(back.waiting, 0);
  assert.deepEqual(back.asking, []);
});

test("the Helper menu projects account rings and follows readings and sign-out", { timeout: 60000 }, async t => {
  const binary = boxBinary();
  if (!binary.typescript && process.env.KUVO_CONFORMANCE_AGENT_FIXTURE !== "1") {
    return t.skip("Use the agent-runtime-fixture build for the plan-limit source stand-in.");
  }
  const { computer, relay } = await bench(t);
  const here = await computer("Helper account rings");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const claude = { service: "claude", title: "Claude", boxes: [{ here: true }, { key: member.key }, { key: member.key }] };
  const other = { service: "codex", title: "Codex · Work", boxes: [{ key: main.key }], rings: { short: { used: 1.4, level: "over" }, long: { used: "bad", level: "calm" } } };
  let rows = [claude, other, { service: "ended", title: "Ended", ended: true }, { service: "invalid" },
    { service: "gemini", title: "Gemini", boxes: [], rings: { short: { used: -0.2, level: "calm" } } }];
  const streams = new Set();
  if (binary.typescript) {
    const service = createServer((req, res) => {
      if (req.url === "/api/kuvo/limits") {
        res.writeHead(200, { "content-type": "application/json" });
        return res.end(encode({ rows }));
      }
      if (req.url === "/api/kuvo/usage-events") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.write('data: {"type":"server.connected"}\n\n');
        streams.add(res);
        res.once("close", () => streams.delete(res));
        return;
      }
      res.writeHead(404).end();
    });
    service.listen(0, "127.0.0.1");
    await once(service, "listening");
    t.after(() => { service.close(); service.closeAllConnections(); });
    // The TypeScript resident leaves a running services owner in place.
    const serviceOwner = launch(process.execPath, ["-e", "setTimeout(() => {}, 120_000)", "box-services"], here.env, here.home);
    t.after(() => serviceOwner.stop());
    write(path.join(here.home, "run/box-services.json"), encode({ formatVersion: 1, pid: serviceOwner.child.pid, port: service.address().port, password: "a".repeat(48) }));
  }
  const publish = next => {
    rows = next;
    if (binary.typescript) {
      for (const stream of streams) stream.write('data: {"type":"kuvo.limits.updated","data":{}}\n\n');
    } else write(path.join(here.home, "run/plan-limit-rows-fixture.json"), encode(rows));
  };
  publish(rows);
  const resident = await here.start().ready();
  const menu = async () => {
    const answer = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const initial = await until(async () => {
    const facts = await menu();
    return facts.rings.length === 3 && facts;
  }, "the limits source to publish its rows");
  const expected = [{ service: "claude", title: "Claude" }, { service: "codex", title: "Codex · Work", short: { used: 1, level: "over" } },
    { service: "gemini", title: "Gemini", short: { used: 0, level: "calm" } }];
  assert.deepEqual(initial.rings, expected);
  assert.deepEqual(initial.computers[0].rings, expected.slice(0, 2));
  assert.deepEqual(initial.computers.find(row => row.key === member.key).rings, expected.slice(0, 1));
  const events = await openLine(resident, "", "kuvo/box/at-work/events", {}, 40_000);
  try {
    const frames = events.frames();
    assert.deepEqual((await frames.next()).value.rings, expected);
    if (binary.typescript) await until(() => streams.size > 0, "the resident to follow its services limits events");
    const reading = { ...claude, rings: { short: { used: 0.62, level: "calm" }, long: { used: 0.34, level: "calm" } } };
    publish([reading]);
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.rings.length !== 1);
    assert.deepEqual(changed.value.rings, [{ service: "claude", title: "Claude", short: reading.rings.short, long: reading.rings.long }]);
    assert.deepEqual(changed.value.computers[0].rings, changed.value.rings);
    assert.deepEqual(changed.value.computers.find(row => row.key === member.key).rings, changed.value.rings);
    publish([]);
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.rings.length !== 0);
    assert.ok(changed.value.computers.every(row => row.rings.length === 0));
  } finally { events.close(); }
});

test("the Helper menu applies only to an own-home Mac", async t => {
  if (process.platform !== "darwin") return t.skip("Only a Mac's Helper has a menu.");
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("Helper menu applicability");
  write(path.join(here.home, "box/kind"), "mac\n");
  write(path.join(here.home, "run/mac-link.json"), encode({ phones: true, relay: relay.url, name: "Menu Mac", app: "0.8.0" }));
  const child = startBox({ binary, home: here.home, relay, env: here.env, mac: true });
  try {
    const resident = await child.ready();
    const answer = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual([answer.json.applies, answer.json.working, answer.json.background, answer.json.busy], [true, 0, 0, false]);
    assert.equal(answer.json.computers[0].kind, "mac");
    assert.equal(answer.json.computers[0].name, "Menu Mac");
    const info = await request(resident, "GET", "kuvo/info");
    assert.ok(info.json.features.includes("box.atWork"));
  } finally { await child.stop(); }
});


test("the Helper menu includes a known session's background work in the list", { timeout: 45000 }, async t => {
  // (On the Rust box the conversation is a coding agent's, on the scripted Grok.)
  const rust = !boxBinary().typescript;
  const { computer } = await bench(t, { agents: rust });
  const here = await computer("Helper retained background");
  const bot = "bot_background", folder = path.join(here.home, "bots", bot);
  const session = sessionOf({ id: "ses_background", title: "Background task", directory: folder });
  if (rust) here.agents.seed(session.id, { title: session.title, directory: folder });
  else here.engine.sessions.push(session);
  write(path.join(folder, "bot.json"), encode({ kuvo: 1, id: bot, name: "Background bot" }));
  write(path.join(folder, "session"), session.id);
  const file = path.join(here.home, "run/work/background.json");
  const task = id => ({ tasks: [{ id, since: Date.now() }] });
  await menuBackground(file, { [session.id]: task("task_local"), ses_orphan: task("task_orphan") });
  const resident = await here.start().ready();
  const read = async () => {
    const answer = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const facts = await until(async () => { const facts = await read(); return facts.working === 1 && facts; }, "the known background session to be listed as working");
  assert.deepEqual(facts.sessions, [{ id: session.id, title: session.title, bot: "Background bot" }]);
  assert.equal(facts.background, 1);
  assert.equal(facts.busy, true);
  const list = await request(resident, "GET", "kuvo/sessions/list");
  assert.equal(list.json.sessions[session.id].running, true);
  const events = await openLine(resident, "", "kuvo/box/at-work/events", {}, 20_000);
  try {
    const frames = events.frames();
    assert.equal((await frames.next()).value.working, 1);
    await menuBackground(file, {});
    // The engine's next session event observes the new background inventory too (the Rust box
    // follows the inventory itself).
    if (!rust) here.engine.emit({ type: "session.updated", data: { sessionID: session.id, info: session } });
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.busy);
    assert.equal(changed.value.working, 0);
    assert.equal(changed.value.background, 0);
  } finally { events.close(); }
});
