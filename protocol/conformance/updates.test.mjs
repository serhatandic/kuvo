// The update command admits only signed manifests and checks the selected pack before staging.
// Each scenario uses freshly generated test signing keys and isolated local packs.
// The legacy returning-member scenario requires the stored beta.60 executable in
// KUVO_CONFORMANCE_BETA60_BOX_BIN; the independent-updater scenario uses KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.
import { releasedFixture, releasedPack } from "./released-pack.mjs";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash, createHmac, createPrivateKey, createPublicKey, generateKeyPairSync, sign } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Worker } from "node:worker_threads";
import { gzipSync } from "node:zlib";

import { queueReady, boxBinary, boxCommand, helperFixtureKeeper, isolatedEnv, launch, localRelay, openLine, readJSON, relayAddress, request, scratch, startBox, typescriptRuntime, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { announcedBy, loadWire } from "./paired.mjs";
import { bench } from "./bench.mjs";
import { boxPack } from "./installed-app.mjs";
import { askFirst, canUse, claudeEnvironment, headers, heldClaude, holderRecords, result, seedSession, settingsEngine, startClaudeBridge, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { agentsOn } from "./acp.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { seedLongOutputHistory } from "./output-history.mjs";
import { sessionOf } from "./engine.mjs";
import "./update-helper.mjs";
import { digest, encode, engineFeed, envelope as signEnvelope, keypair, linuxInstallMedia, releaseProgram, target, targets } from "./install-media.mjs";
import { onWsl, windowsSide, wslSession } from "./wsl-side.mjs";
import { saveItems } from "./queue-store.mjs";

const envelope = (body, key, claimed) => signEnvelope(
  body.launch === "rust" && body.switchAt === undefined
    ? { ...body, switchAt: new Date(0).toISOString() } : body, key, claimed);

const { peerTransferMs, keeperTrialMs } = readJSON(new URL("../../box/resources/shared/fleet-timing.json", import.meta.url));
const releaseReturnMs = peerTransferMs + keeperTrialMs;
const firstPreparationMs = 90_000;
const leaseElectionMs = 30_000;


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
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, "update-home");
  const release = path.join(root, "release");
  const key = keypair();
  privateWindowsHome(home);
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

test("publishing signs the publication time as the switch time without changing packs", t => {
  const { release, key, body } = box(t);
  const signed = signEnvelope({ ...body, released: "2020-01-01T00:00:00Z" }, key);
  const file = path.join(release, "boxes.json");
  write(file, encode(signed));
  const started = Date.now();
  const run = spawnSync(process.execPath, [fileURLToPath(new URL("../../scripts/sign-box.mjs", import.meta.url)), "--schedule", file], {
    env: { ...isolatedEnv(release), KUVO_BOX_SIGNING_KEY: key.privateKey.export({ type: "pkcs8", format: "pem" }) },
    encoding: "utf8", timeout: 15000,
  });
  assert.equal(run.status, 0, run.stderr);
  const published = JSON.parse(run.stdout);
  const manifest = JSON.parse(Buffer.from(published.manifest, "base64"));
  assert.equal(published.key, key.key);
  assert.equal(published.signature, signEnvelope(manifest, key).signature);
  assert.deepEqual(manifest.pack, body.pack);
  assert.ok(Date.parse(manifest.released) >= started && Date.parse(manifest.released) <= Date.now());
  assert.equal(manifest.switchAt, manifest.released);
});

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

test("a release whose Mac Helper can't read the Keychain items goes back by itself with the keys kept", { timeout: releaseReturnMs + 3 * keeperTrialMs + firstPreparationMs }, t => {
  const swift = process.env.KUVO_UPDATE_HELPER_BIN;
  if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
  return macHelperRelease(t, swift, true, "refused");
});

test("a release tried while the Mac's Keychain is locked is confirmed once it's unlocked", { timeout: releaseReturnMs + keeperTrialMs + firstPreparationMs }, t => {
  const swift = process.env.KUVO_UPDATE_HELPER_BIN;
  if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
  return macHelperRelease(t, swift, true, "locked");
});

for (const [ends, program] of [["without an error", "/usr/bin/true"], ["with an error", "/usr/bin/false"]]) {
  test(`a release whose Mac Helper ends at once ${ends} goes back by itself, and a later one still installs`, { timeout: 2 * releaseReturnMs + 2 * keeperTrialMs + firstPreparationMs }, t => {
    const swift = process.env.KUVO_UPDATE_HELPER_BIN;
    if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
    return macHelperRelease(t, swift, true, "readable", program);
  });
}

// `endsAtOnce`: the program the next release's Helper is instead, which never starts its keeper.
// `keys`: what the next release's Helper finds. It can read the items (`readable`), they trust only
// the build before it, as after a change of signing certificate (`refused`), or the Keychain is
// locked as it starts (`locked`).
async function macHelperRelease(t, swift, renew = false, keys = "readable", endsAtOnce = undefined) {
  const binary = boxBinary();
  if (process.platform !== "darwin") return t.skip("This is the Mac Helper's native foreground resident.");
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
  // (Without the real one, a shell stands in for it: what counts is which release's bundle it's in.)
  const signHelper = (build, program = swift ?? "/bin/bash") => {
    write(path.join(helperBundle, executable), fs.readFileSync(program), { mode: 0o700 });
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
  let bundleFiles = signHelper(1);
  const native = fs.readFileSync(releaseProgram(binary));
  const keeperSource = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", engineVersion);
  const starter = swift ? helperFixtureKeeper(keeperSource) : keeperSource;
  const setsid = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url));
  const packFiles = version => ({ "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n"),
    "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid });
  const writeTree = (folder, version) => {
    const files = packFiles(version);
    for (const [name, bytes] of Object.entries(files)) write(path.join(folder, name), bytes, { mode: 0o700 });
    fs.mkdirSync(path.join(folder, "bin/opencode-plugins"), { recursive: true });
    fs.cpSync(helperBundle, path.join(folder, "bin/Kuvo Helper.app"), { recursive: true });
    write(path.join(folder, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])),
      bundles: { "bin/Kuvo Helper.app": bundleFiles } }));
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
  if (renew || !swift) bundleFiles = signHelper(2, endsAtOnce);
  const packed = (folder, version) => {
    writeTree(folder, version);
    const tar = path.join(release, `signed-${version}.tar`);
    assert.equal(spawnSync("tar", ["cf", tar, "-C", folder, "box.json", "bin"], { timeout: 90000 }).status, 0);
    return gzipSync(fs.readFileSync(tar), { level: 1 });
  };
  const packBytes = packed(tree, next);
  // The release after one whose Helper doesn't start, with a Helper that does.
  const later = "0.8.2", laterTree = path.join(release, "later");
  if (endsAtOnce) bundleFiles = signHelper(3);
  const laterBytes = endsAtOnce && packed(laterTree, later);
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const key = keypair();
  let offered = false, signed, checks = 0;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") {
      checks++;
      return offered ? res.end(signed) : res.writeHead(404).end();
    }
    if (req.url === "/next.tar.gz" && offered) return res.end(packBytes);
    if (req.url === "/later.tar.gz" && offered) return res.end(laterBytes);
    res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const pack = { url: `${url}/next.tar.gz`, sha256: digest(packBytes) };
  const offer = (version, pack) => encode(envelope({ kuvo: "box/1", version, engine: engineVersion, spreads: true, launch: "rust", pack,
    packs: { [target]: pack }, darwin: { [process.arch === "arm64" ? "aarch64" : "x86_64"]: engine.build } }, key));
  signed = offer(next, pack);
  const tools = path.join(here.env.HOME, "tools");
  // The test is launchd: it starts the Helper. Where it's asked to, it hears of it in this file.
  const kicked = path.join(here.env.HOME, "launchd-kicked"), warped = path.join(here.env.HOME, "clock-warped");
  write(path.join(tools, "launchctl"), endsAtOnce
    ? '#!/bin/sh\ncase "$1" in kickstart|bootstrap) echo kicked >>"$HOME/launchd-kicked" ;; print) ;; *) exit 1 ;; esac\n'
    // (A keeper starting only reads which group it runs in: whether cron started it.)
    : `#!/bin/sh
case "$#:$1:$2" in 2:print:pid/|2:print:pid/*[!0-9]*) ;; 2:print:pid/*) exit 0 ;; esac
touch "$HOME/launchd-contacted"
exit 1
`, { mode: 0o700 });
  // While that file is there, the trial's clock runs five times as fast from when it says.
  if (endsAtOnce) write(path.join(tools, "date"), `#!/bin/sh
if [ "$*" = +%s ] && read -r from 2>/dev/null <"$HOME/clock-warped"; then
  now=$(/bin/date +%s); echo $((from + (now - from) * 5))
else exec /bin/date "$@"; fi
`, { mode: 0o700 });
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  // The keeper's real round where the Helper before leaves, and its keeper with it, within one.
  const round = endsAtOnce ? "15" : "1";
  const env = { ...here.env, HOME: here.env.HOME, KUVO_HOME: home, PATH: `${tools}:${here.env.PATH}`,
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEP_ROUND: round, KUVO_TEST_UNINSTALL_TOOLS: tools };
  const shell = path.join(home, "bin/kuvo-start");
  const startHelperChild = () => {
    const child = launch(path.join(home, "bin/Kuvo Helper.app", executable), ["-c", '/bin/sh "$0" serve; exit $?', shell], env, home);
    child.child.stdin.write(JSON.stringify({ password: "fixture-helper", renews: true }) + "\n");
    return child;
  };
  const keychain = path.join(here.env.HOME, "fixture.keychain-db");
  const password = "temporary-keychain-fixture";
  const security = (...args) => spawnSync("/usr/bin/security", args, { env, stdio: "ignore" });
  // An item as `security` lists it, its secret never asked for.
  const listed = (service, account) => {
    const said = spawnSync("/usr/bin/security", ["find-generic-password", "-s", `${helperID}.${service}`, "-a", account, keychain], { env, encoding: "utf8" });
    assert.equal(said.status, 0, `${service}/${account} must still be there`);
    return said.stdout;
  };
  // (A test's Helper unlocks its keychain itself, with the password it's given.)
  let given = password;
  // How often it looks for a new build of it: at once here, but for the Helper before a refused one,
  // which stays some seconds after the switch as a real one does (it looks every ten).
  // One before a Helper that ends at once leaves two seconds after it, once the switch is over.
  let looks = keys === "refused" ? "30" : endsAtOnce ? "2" : "0.2";
  const startRealHelper = () => launch(path.join(home, "bin/Kuvo Helper.app", executable), ["keep", "--home", home, "--test-keychain", keychain, "--test-keychain-password", given, "--test-look-every", looks], env, home);
  let keychainCreated = false, helperChild, judge;
  const serve = path.join(run, "serve.json");
  const diagnostics = () => `the Helper's foreground child did not answer\n${helperChild?.log()}\n${fs.existsSync(path.join(run,"serve.log")) ? fs.readFileSync(path.join(run,"serve.log"),"utf8").slice(-3000) : ""}`;
  const ready = earlier => until(async () => {
    if (helperChild.child.exitCode !== null) throw new Error(diagnostics());
    try {
      const record = readJSON(serve);
      if (record.pid === earlier) return false;
      return (await request(record, "GET", "kuvo/info")).status === 200 && record;
    } catch { return false; }
  }, diagnostics, 25000);
  // The next release's Helper can't read the items: the release before comes back with its own
  // Helper, the same identity and the items as they were.
  const goesBack = async ({ before, identity, items, nextTarget }) => {
    const bin = () => fs.readlinkSync(path.join(home, "bin"));
    await until(() => {
      if (bin() === nextTarget && !fs.existsSync(path.join(run, "previous"))) {
        throw new Error("the release was confirmed though its own Helper can't read the Keychain items\n" +
          fs.readFileSync(path.join(run, "update-start.log"), "utf8") + diagnostics());
      }
      return bin() === selected;
    }, () => "the release before should come back\n" + diagnostics(), 2 * keeperTrialMs);
    assert.equal((await helperChild.exited).code, 75, "the refused release's Helper leaves for the one before\n" + diagnostics());
    helperChild = startRealHelper();
    const after = await ready(before.pid);
    assert.equal((await request(after, "GET", "kuvo/setup")).json.you?.key, identity);
    assert.deepEqual(["key", "secret", "sign"].map(account => listed("phone-link", account)), items);
    listed("vault", "files");
    const status = await until(async () => {
      const said = (await request(after, "GET", "kuvo/update")).json;
      return said.last?.result === "failed" && said;
    }, "the failed update must be reported");
    assert.equal(status.version, current);
    assert.deepEqual([status.last.from, status.last.to], [current, next]);
    assert.equal(status.last.message, `${next} couldn't read Kuvo's keys in your Keychain, so this Mac went back to ${current}. Your keys and conversations are safe.`);
    assert.ok(fs.readFileSync(path.join(run, "update-cannot"), "utf8").includes(` ${next} ${pack.sha256.slice(0, 12)}`));
    assert.match(fs.readFileSync(path.join(run, "update-cannot-reason"), "utf8"), /phone-link\/key.*-25\d\d\d/);
    t.diagnostic(fs.readFileSync(path.join(run, "update-cannot-reason"), "utf8").trim());
    // The offer is still there: it isn't tried again.
    const checked = checks;
    await until(() => checks > checked || readJSON(path.join(run, "update.json")).round, "the updater goes on");
    assert.equal(bin(), selected);
    helperChild.child.kill("SIGTERM");
    assert.equal((await helperChild.exited).code, 0, diagnostics());
  };
  // The next release's Helper ends each time it's started: the release before comes back, started by
  // this Mac's launchd as Kuvo asks it to, says so, and installs the release after it.
  const goesBackThenOn = async ({ before, identity, nextTarget }) => {
    const bin = () => fs.readlinkSync(path.join(home, "bin"));
    const told = () => { try { return fs.readFileSync(path.join(run, "update-start.log"), "utf8"); } catch { return ""; } };
    const kicks = () => { try { return fs.readFileSync(kicked, "utf8").split("\n").length - 1; } catch { return 0; } };
    // As launchd does: again a while after an error, after 0 only where it's asked.
    let stopped = false, heard = 0;
    const launchd = (async () => {
      while (!stopped) {
        const asked = kicks(), { exitCode, signalCode } = helperChild.child;
        if (exitCode !== null || signalCode !== null) {
          if (asked > heard || exitCode !== 0) helperChild = startRealHelper();
        }
        heard = asked;
        await new Promise(resolve => setTimeout(resolve, 1000));
      }
    })();
    try {
      write(warped, `${Math.floor(Date.now() / 1000)}\n`);
      await until(() => bin() === selected, () => `the release before should come back\n${told()}\n${diagnostics()}`, keeperTrialMs);
      fs.rmSync(warped);
      const back = await until(() => {
        try { const record = readJSON(serve); return record.pid !== before.pid && record; } catch { return false; }
      }, () => `the release before should start again\n${told()}\n${diagnostics()}`, 40000);
      await until(async () => { try { return (await request(back, "GET", "kuvo/info")).status === 200; } catch { return false; } }, diagnostics, 25000);
      assert.equal((await request(back, "GET", "kuvo/setup")).json.you?.key, identity);
      const failed = await until(async () => {
        const said = (await request(back, "GET", "kuvo/update")).json;
        return said.last?.result === "failed" && said;
      }, "the failed update must be reported");
      assert.deepEqual([failed.version, failed.last.from, failed.last.to], [current, current, next]);
      assert.doesNotMatch(failed.last.message, /Keychain/);
      assert.match(fs.readFileSync(path.join(run, "update-cannot-reason"), "utf8"), /Kuvo Helper wasn't running/);
      assert.equal(fs.existsSync(path.join(run, "previous")), false);

      const laterPack = { url: `${url}/later.tar.gz`, sha256: digest(laterBytes) };
      signed = offer(later, laterPack);
      // (Its own check may have found that release already, and be installing it: 409.)
      const manual = await request(back, "POST", "kuvo/update", { now: true });
      assert.ok([202, 409].includes(manual.status), manual.text);
      const laterTarget = `versions/${later}-${laterPack.sha256.slice(0, 12)}/bin`;
      await until(() => bin() === laterTarget, () => `a later release must still install\n${told()}\n${diagnostics()}`, releaseReturnMs);
      await until(() => !fs.existsSync(path.join(run, "previous")), () => `the later release must be confirmed\n${told()}\n${diagnostics()}`, keeperTrialMs);
      assert.equal(bin(), laterTarget);
      t.diagnostic(told().trim());
    } finally {
      stopped = true;
      await launchd;
    }
    helperChild.child.kill("SIGTERM");
    assert.equal((await helperChild.exited).code, 0, diagnostics());
  };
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
        const trusted = ["-T", beforeBundle, ...(keys === "refused" ? [] : ["-T", nextBundle]), ...(endsAtOnce ? ["-T", path.join(laterTree, "bin/Kuvo Helper.app")] : [])];
        const fileKey = JSON.stringify({ key: Buffer.alloc(32, 4).toString("base64url"), generations: {} });
        for (const [service, account, secret] of [
          ["phone-link", "key", "k".repeat(32)], ["phone-link", "secret", "s".repeat(32)],
          ["phone-link", "sign", "g".repeat(32)], ["vault", "files", fileKey],
        ]) {
          assert.equal(security("add-generic-password", "-s", `${helperID}.${service}`, "-a", account, "-w", secret, ...trusted, keychain).status, 0);
        }
      }
      write(path.join(run, "helper-fixture.env"), ["KUVO_SANDBOX=off", "RUST_BACKTRACE=1", `KUVO_TEST_KEEP_ROUND=${round}`, `KUVO_TEST_RELAY=${relay.url}`, `KUVO_RELAY_URL=${relay.url}`, `KUVO_TEST_RELEASE_FEED=${url}/boxes.json`, `KUVO_TEST_RELEASE_KEY=${key.key}`, `KUVO_TEST_UNINSTALL_TOOLS=${tools}`,
        `KUVO_TEST_KEYCHAIN=${keychain}`, `KUVO_TEST_KEYCHAIN_PASSWORD=${keys === "locked" ? "not-its-password" : password}`].join("\n") + "\n");
      if (endsAtOnce) {
        const job = spawnSync(path.join(home, "bin/kuvo-box"), ["helper", "install"], { env, cwd: home, encoding: "utf8" });
        assert.equal(job.status, 0, job.stdout + job.stderr);
      }
      helperChild = startRealHelper();
    } else {
      helperChild = startHelperChild();
    }
    const before = await ready();
    const identity = renew && (await request(before, "GET", "kuvo/setup")).json.you?.key;
    if (renew) assert.ok(identity, "the first Helper must supply its fixture link identity");
    const items = keys === "refused" && ["key", "secret", "sign"].map(account => listed("phone-link", account));
    await until(() => !fs.existsSync(backup), "the old data copy should go while the Helper's resident answers");
    assert.equal(fs.readFileSync(rollback, "utf8"), "the trial's saved data");
    if (!swift) {
      assert.equal(fs.readFileSync(path.join(run, "previous"), "utf8").trim(), old);
      // (Its parent is a Helper to it, as on a Mac's own Kuvo.)
      judge = launch("/bin/sh", ["-c", '/bin/sh "$1" keep & keeper=$!; trap "kill $keeper" TERM; wait', path.join(home, "bin/Kuvo Helper.app", executable), shell], env, home);
    }
    await until(() => fs.existsSync(path.join(run, "box.pid")), diagnostics);
    await until(() => !fs.existsSync(path.join(run, "previous")), () => "the separate shell guard must confirm\n" + diagnostics(), keeperTrialMs);
    assert.equal(readJSON(serve).pid, before.pid);
    const state = path.join(run, "update.json");
    // (The updater still says it's checking for a moment after it saves the outcome.)
    await until(async () => checks > 0 && fs.existsSync(state) && readJSON(state).round &&
      (await request(before, "GET", "kuvo/update")).json.updating === null,
      "the first automatic 404 check should finish after trial confirmation");
    if (keys === "refused") {
      // It looks now (it writes this again as it does), so the switch has the time till its next.
      const noted = path.join(run, "permissions.json");
      fs.rmSync(noted, { force: true });
      await until(() => fs.existsSync(noted), "the Helper looks again", 40000);
    }
    offered = true;
    const manual = await request(before, "POST", "kuvo/update", { now: true });
    assert.equal(manual.status, 202, manual.text);
    const nextTarget = `versions/${next}-${pack.sha256.slice(0,12)}/bin`;
    await until(() => fs.readlinkSync(path.join(home, "bin")) === nextTarget, "the signed switch should select the next native release", releaseReturnMs);
    if (renew) {
      const prior = helperChild.child.pid;
      if (!endsAtOnce) looks = "0.2";
      if (keys === "refused") {
        // The Helper from before starts the new release's server, which reads the keys through it.
        const under = await ready(before.pid);
        assert.equal((await request(under, "GET", "kuvo/setup")).json.you?.key, identity);
        assert.equal(helperChild.child.exitCode, null, "the Helper from before the update still runs");
      }
      await until(() => helperChild.child.exitCode !== null || helperChild.child.signalCode !== null,
        "the old Helper must leave for the newly selected signed bundle", keeperTrialMs);
      assert.equal((await helperChild.exited).code, 75, diagnostics());
      if (endsAtOnce) {
        await goesBackThenOn({ before, identity, nextTarget });
        return;
      }
      if (keys === "locked") {
        given = "not-its-password";
        assert.equal(security("lock-keychain", keychain).status, 0);
      }
      // What launchd would do for a nonzero exit, only in this fixture.
      helperChild = startRealHelper();
      assert.notEqual(helperChild.child.pid, prior);
      if (keys === "refused") {
        await goesBack({ before, identity, items, nextTarget });
        return;
      }
      if (keys === "locked") {
        await until(() => fs.existsSync(path.join(run, "host.json")) && fs.existsSync(path.join(run, "box.pid")), diagnostics);
        // (Long enough for a server that ends at once to be started more than once.)
        await new Promise(resolve => setTimeout(resolve, 10000));
        assert.equal(fs.readlinkSync(path.join(home, "bin")), nextTarget);
        assert.ok(fs.existsSync(path.join(run, "previous")), "nothing is decided while the Keychain is locked");
        assert.equal(security("unlock-keychain", "-p", password, keychain).status, 0);
      }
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
    }, () => `the confirmed release must have a saved outcome\n${fs.readFileSync(state, "utf8")}\n${judge?.log()}\n${diagnostics()}`, keeperTrialMs);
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
    if (!swift) helperChild?.child.stdin.end();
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

// System Settings quits Kuvo Helper after some switches and opens it again: it says so before it goes,
// and the turn carries on. Quit any other way, Kuvo stops: the turn ends as interrupted. A message
// waiting behind it is never lost.
for (const quit of ["reopened", "quit"]) {
  test(`a Claude turn waiting on its question ${quit === "reopened" ? "carries on across Quit & Reopen of Kuvo Helper" : "is ended when Kuvo Helper is quit"}, and a waiting message is kept`,
    { timeout: releaseReturnMs + firstPreparationMs }, t => heldAcrossSwitch(t, "helper", undefined, false, quit));
}

test("a signed shell-kept release with changed engine plugin files still switches and keeps a held turn", {
  timeout: releaseReturnMs + firstPreparationMs,
}, t => heldAcrossSwitch(t, "shell", undefined, true));

test("the previous release updates itself from the signed feed with a held turn and saved work", {
  timeout: releaseReturnMs + firstPreparationMs,
}, t => {
  const predecessor = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (!predecessor) return t.skip("Supply the released executable people run now in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.");
  return heldAcrossSwitch(t, "rust", predecessor);
});

async function heldAcrossSwitch(t, keeper, predecessor, changedPlugin = false, quit = undefined) {
  const binary = boxBinary();
  if (process.platform !== "darwin") return t.skip("A signed switch of the native box, with the Mac's engine build.");
  const { computer, relay } = await bench(t);
  const here = await computer(`Held across a ${keeper} switch`);
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  if (keeper === "helper") write(path.join(home, "box/kind"), "mac\n");
  const current = predecessor ? "0.8.0-beta.57" : "0.8.0", next = "0.8.1", engineVersion = "2.2.6";
  const selected = `versions/${current}-222222222222/bin`;
  const native = fs.readFileSync(releaseProgram(binary));
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", engineVersion);
  const setsid = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url));
  const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
  const writeTree = (folder, version, program = native) => {
    // Beta.64 requires the templates array even for a bot made without a template.
    // Only its starting installation needs it. Sign the new release with its own words.
    const botWords = predecessor && version === current
      ? Buffer.from(JSON.stringify({ templates: [], ...JSON.parse(words) })) : words;
    const files = { "bin/kuvo-box": program, "bin/bot-words.json": botWords,
      "bin/box-version": Buffer.from(version + "\n"), "bin/kuvo-start": starter, "bin/kuvo-setsid": setsid };
    if (version === next && changedPlugin) files["config/opencode/plugins/rehearsal.js"] = Buffer.from("// updated compatibility plugin\n");
    if (version === next && process.env.KUVO_CONFORMANCE_KEEPER_BIN)
      files["bin/kuvo-keeper"] = fs.readFileSync(process.env.KUVO_CONFORMANCE_KEEPER_BIN);
    for (const [name, bytes] of Object.entries(files)) write(path.join(folder, name), bytes, { mode: 0o700 });
    fs.mkdirSync(path.join(folder, "bin/opencode-plugins"), { recursive: true });
    write(path.join(folder, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])) }));
  };
  writeTree(path.join(home, path.dirname(selected)), current, predecessor ? fs.readFileSync(predecessor) : native);
  if (keeper === "rust") {
    write(path.join(home, "active-release"), selected + "\n");
    write(path.join(home, "bin/bot-words.json"), fs.readFileSync(path.join(home, selected, "bot-words.json")));
  }
  else fs.symlinkSync(selected, path.join(home, "bin"), "dir");
  write(path.join(run, "engine.json"), encode({ ...here.engine.record, version: engineVersion }));
  const release = path.join(here.env.HOME, "release"), tree = path.join(release, "tree");
  writeTree(tree, next);
  const tar = path.join(release, "signed.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin", ...(changedPlugin ? ["config"] : [])], { timeout: 90000 }).status, 0);
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 1 });
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const key = keypair();
  let offered = false, checks = 0;
  const pending = [];
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") {
      checks++;
      if (predecessor && !offered) { pending.push(res); return; }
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
  const signed = encode(envelope({ switchAt: new Date(0).toISOString(), kuvo: "box/1", version: next, engine: engineVersion, spreads: true, launch: "rust", pack,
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
    // (A question never holds the agent: told the answer comes as a message, it carries on in its
    // turn, and takes the answer there.)
    { reply: "q1", deny: [
      { wait: "user" },
      { type: "assistant", message: { id: "m_after", role: "assistant", model: "opus", content: [{ type: "text", text: "After the answer." }] }, parent_tool_use_id: null, session_id: "$SESSION" },
      result(["$UUID", "$UUID2"]),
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
  const log = () => [started?.log(), judge?.log(), ...["update.json", "keeper-updates.log", "serve.log"].map(name => {
    const file = path.join(run, name);
    return fs.existsSync(file) ? `${name}: ${fs.readFileSync(file, "utf8").slice(-3000)}` : `${name}: none`;
  })].join("\n");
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
      judge = boxCommand(predecessor ? boxBinary(predecessor) : binary, home, env, relay, ["keep"]);
    }
    const first = await ready();
    residents.push(first.pid);
    const asked = await request(first, "POST", route + "/prompt", { id: "msg_held_switch", text: "ask me before the update" }, headers);
    assert.equal(asked.status, 200, asked.text);
    const forms = async listener => (await request(listener, "GET", route + "/form", undefined, headers)).json?.data ?? [];
    const [question] = await until(async () => { const open = await forms(first); return open.length && open; }, "the turn should be waiting on its question");
    const held = await until(() => heldClaude(home, session), "Claude's holder should be recorded");
    const state = path.join(run, "update.json");
    let item, bot, setup;
    if (predecessor) {
      setup = (await request(first, "GET", "kuvo/setup")).json;
      const added = await request(first, "POST", "kuvo/work-queue/items", { title: "Rehearsal work", operation: "rehearsal-work" }, headers);
      assert.equal(added.status, 200, added.text);
      item = added.json.item.id;
      const made = await request(first, "POST", "kuvo/bots", { name: "Rehearsal bot", request: "rehearsal-bot", model: { providerID: "claude-code", id: "opus" } }, headers);
      assert.equal(made.status, 201, made.text);
      bot = made.json.id ?? made.json.bot?.id;
      assert.ok(bot, made.text);
      await until(() => pending.length, "the released resident checks for updates without being asked");
    } else {
      await until(async () => checks > 0 && fs.existsSync(state) && readJSON(state).round &&
        (await request(first, "GET", "kuvo/update")).json.updating === null, "its first automatic check should finish");
    }
    const began = performance.now();
    if (quit) {
      const behind = await request(first, "POST", route + "/prompt", { id: "msg_behind", text: "and this after", delivery: "queue" }, headers);
      assert.equal(behind.status, 200, behind.text);
      if (quit === "reopened") started.child.stdin.write('{"returns":true}\n');
      started.child.stdin.end();
      assert.equal((await started.exited).code, 0, log());
      started = startHelper();
    } else {
      offered = true;
      for (const response of pending) response.end(signed);
      if (!predecessor) {
        const manual = await request(first, "POST", "kuvo/update", { now: true });
        assert.equal(manual.status, 202, manual.text);
      }
      const selects = `versions/${next}-${pack.sha256.slice(0, 12)}/bin`;
      const selected = () => keeper === "rust" ? fs.readFileSync(path.join(home, "active-release"), "utf8").trim() : fs.readlinkSync(path.join(home, "bin"));
      await until(() => selected() === selects, () => `the switch should select ${next}\n${log()}`, releaseReturnMs);
      if (keeper === "helper") {
        // What Kuvo Helper does when its server ends: it starts the selected one.
        assert.equal((await started.exited).code, 0, log());
        started = startHelper();
      }
    }
    const second = await ready(first.pid);
    residents.push(second.pid);
    const waiting = async () => JSON.stringify((await request(second, "GET", `kuvo/sessions/${session}/queue?items=1`, undefined, headers)).json);
    if (quit === "quit") {
      const rows = await until(async () => { const all = await transcript(second, route); return all.some(row => row.type === "idle") && all; },
        () => `the stopped turn should be closed\n${log()}`, 20000);
      assert.equal(rows.find(row => row.type === "idle").outcome, "interrupted");
      await until(async () => (await waiting()).includes("and this after") || (await transcript(second, route)).some(row => row.id === "msg_behind"),
        () => `the waiting message should be kept\n${fs.readFileSync(path.join(home, "agents/sessions", session, "agent.json"), "utf8")}`, 20000);
      resident = second;
      return;
    }
    if (predecessor) {
      await until(() => !fs.existsSync(path.join(run, "previous")), "the released keeper confirms its trial", keeperTrialMs);
      t.diagnostic("released resident confirmed in " + Math.round(performance.now() - began) + " ms");
      const saved = await request(second, "GET", "kuvo/work-queue/items/" + item);
      assert.equal(saved.json?.item?.title, "Rehearsal work", saved.text);
      const bots = await request(second, "GET", "kuvo/bots");
      assert.ok(bots.json.bots.some(row => row.id === bot && row.name === "Rehearsal bot"), bots.text);
      assert.equal((await request(second, "GET", "kuvo/setup")).json.setup, setup.setup);
    }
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
    if (quit) {
      await until(async () => (await transcript(second, route)).some(row => row.type === "user" && row.text === "and this after"),
        () => `the waiting message should go out after the turn\n${log()}`, 20000);
    }
    assert.ok(rows.filter(row => row.type === "idle").every(row => row.outcome === "succeeded"), JSON.stringify(rows.filter(row => row.type === "idle")));
    assert.ok(rows.some(row => row.type === "user" && row.text?.includes("Tea or coffee?\nTea")), JSON.stringify(rows.filter(row => row.type === "user")));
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
    await check({ desktop }, {}, 403, "Only Kuvo on this Mac registers its app.");
    await check({ desktop }, mac, 403, "Only Kuvo itself says where its desktop app is.");
    for (const invalid of ["Kuvo.app", path.join(here.env.HOME, "Kuvo.txt"), `${here.env.HOME}/../Kuvo.app`, `${here.env.HOME}//Kuvo.app`])
      await check({ desktop: invalid }, app, 400, "Say where the desktop app is: a whole path to it (…/Kuvo.app).");
    await check({}, app, 400, "Say where its tools answer (tools), or that it quits (tools: null).");
    await check("[", app, 400, "Say where its tools answer (tools), or that it quits (tools: null).");
    const events = await openLine(resident, "", "kuvo/computers/events");
    t.after(() => events.close());
    const frames = events.frames();
    assert.equal((await frames.next()).value.computers.find(row => row.here).appCheck, undefined);
    assert.deepEqual((await register({ desktop: desktop + "/", version: desktopVersion })).json, { ...empty, desktop });
    // The desktop actually follows this event line; the new registration is
    // published without waiting for a release-feed check or a new resident.
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); }
    while (changed.value.computers.find(row => row.here).appCheck !== installed);
    events.close();
    let local = (await request(resident, "GET", "kuvo/computers")).json.computers.find(row => row.here);
    assert.deepEqual([local.version, local.kuvo, local.appCheck], [desktopVersion, installed, installed]);
    const routeArgs = ["route"];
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
    await check({ tools, bundle: "Kuvo Code.app" }, app, 400, "Its bundle is a whole path to the app (…/Kuvo.app).");
    await check({ tools, bundle: null }, app, 400, "Its bundle is a whole path to the app (…/Kuvo.app).");
    await check({ tools, host }, mac, 403, "Only Kuvo itself says where its own host answers.");
    await check({ tools: null, host }, mac, 403, "Only Kuvo itself says where its own host answers.");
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
    cleared = await openLine(resident, "", "kuvo/computers/events");
    t.after(() => cleared.close());
    clearing = cleared.frames();
    assert.equal((await clearing.next()).value.computers.find(row => row.here).appCheck, installed);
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
  if (mac && process.platform !== "darwin") return t.skip("A native resident's signed peer announcement.");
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

test("a Mac app-owned home refuses the own-home app registration", async t => {
  if (process.platform !== "darwin") return t.skip("A Mac app-owned folder.");
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("App-owned home");
  write(path.join(here.home, "box/kind"), "mac\n");
  const env = { ...here.env, KUVO_BOX: "mac", KUVO_ENGINE_CONFIG: path.join(here.env.HOME, "config"),
    OPENCODE_PASSWORD: "conformance-local", KUVO_TEST_NO_PEERS: "1" };
  // The predecessor's app-owned server is foreground, not its installed resident.
  const child = startBox({ binary, home: here.home, relay, env, mac: true });
  try {
    const resident = await child.ready();
    for (const method of ["GET", "POST"]) {
      const answer = await request(resident, method, "kuvo/box/app", method === "POST" ? { desktop: path.join(here.env.HOME, "Kuvo.app") } : undefined, { "x-kuvo-from": "app" });
      assert.equal(answer.status, 409, answer.text);
      assert.deepEqual(answer.json, { message: "Only Kuvo on a Mac in its own folder has its app register with it." });
    }
    const menu = await queueReady((method, route) => request(resident, method, route), "kuvo/box/at-work");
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

test("a discarded release signature does not stop the next signed feed check", async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("This uses a Rust resident in a disposable Unix account.");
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


// The predecessor predates Rust launch targets. Its own test-feed seam is
// a command-line option, not the automatic keeper. A direct native pack must
// not be mistaken for a successful unattended migration; use signed repair.
test("released beta.1 refuses a direct Rust pack without replacing its data", { timeout: 90000 }, async t => {
  const binary = boxBinary();
  if (process.platform !== "darwin") return t.skip("Uses the released beta.1 Mac link and Bun");
  const runtime = typescriptRuntime();
  if (!fs.existsSync(runtime)) return t.skip("Supply the released-link runtime in KUVO_CONFORMANCE_BUN");
  const { withTag } = await import("./compat/tagged.mjs");
  const { home, release, env, body } = box(t);
  fs.mkdirSync(path.join(home, "run"), { recursive: true });
  const predecessor = "0.8.0-beta.1";
  const source = path.join(release, "rust-target");
  const files = {
    "bin/kuvo-box": fs.readFileSync(releaseProgram(binary)),
    "bin/kuvo-link.js": fs.readFileSync(new URL("../../box/resources/keeper/legacy-link.js", import.meta.url)),
    "bin/kuvo-start": fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", body.engine),
    "bin/box-version": "0.8.0\n",
  };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", launch: "rust", version: "0.8.0", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(release, "rust-target.tar");
  const packed = spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { timeout: 15000 });
  assert.equal(packed.status, 0, packed.stderr?.toString());
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar)), { engines: { released: "2020-01-01T00:00:00Z" } });
  write(path.join(home, "workspace/notes.txt"), "Keep my work.\n");
  const engine = path.join(home, "engine", body.engine, "opencode");
  fs.mkdirSync(path.dirname(engine), { recursive: true });
  fs.symlinkSync(runtime, engine);
  await withTag("v0.8.0-beta.1", async ({ script }) => {
    const releasedLink = path.join(home, "bin/kuvo-link.js");
    fs.copyFileSync(script, releasedLink);
    const before = fs.readFileSync(releasedLink);
    const started = performance.now();
    const updater = launch(runtime, ["--no-env-file", releasedLink, "update", "--url", offer.updateEnv.KUVO_TEST_RELEASE_FEED,
      "--key", offer.updateEnv.KUVO_TEST_RELEASE_KEY], { ...env, BUN_BE_BUN: "1" }, home, "pipe");
    let output = "";
    updater.child.stdout.on("data", chunk => { output += chunk; });
    try {
      const exit = await updater.exited;
      assert.equal(exit.code, 0, updater.log());
      assert.deepEqual(JSON.parse(output), { result: "failed", message: "The new link doesn't work with it here." });
      assert.equal(offer.downloaded(), 1);
      assert.equal(fs.readFileSync(path.join(home, "bin/box-version"), "utf8").trim(), predecessor);
      assert.deepEqual(fs.readFileSync(releasedLink), before);
      assert.equal(fs.readFileSync(path.join(home, "workspace/notes.txt"), "utf8"), "Keep my work.\n");
      t.diagnostic("released beta.1 refused direct native media in " + Math.round(performance.now() - started) + " ms");
    } finally { await updater.stop(); }
  });
});

test("the live update status reports checks, downloading and their actual saved outcomes", { timeout: 90000 }, async t => {
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("Live update status");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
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
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const start = () => startBox({ binary, home, relay, env });
  const state = path.join(home, "run/update.json");
  let child = start();
  try {
    let resident = await child.ready();
    const status = async () => (await request(resident, "GET", "kuvo/update")).json;
    const sendNow = async () => request(resident, "POST", "kuvo/update", { now: true });
    // What the update menu on another computer reads of this one: how its last look went, and when.
    const look = async () => {
      const { releaseCheck: check, releaseChecked: at, releaseCheckProblem: problem } = (await request(resident, "GET", "kuvo/info")).json;
      return { check, at, problem };
    };
    const begin = async manual => {
      if (manual) {
        const answer = await sendNow();
        assert.equal(answer.status, 202, answer.text);
        assert.equal(answer.json.updating, "checking");
      }
    };
    const waitStatus = (predicate, why) => until(async () => {
      const current = await status();
      return predicate(current) && current;
    }, why, 12000);
    const expectedBase = { setUp: true, version, engine, latest: null, last: null, updating: "checking", blocked: null };
    await begin(false);
    await until(() => checks.length === 1, "the first automatic check is in flight");
    assert.deepEqual(await status(), expectedBase);
    assert.deepEqual(await look(), { check: "checking", at: undefined, problem: undefined });
    const busy = await sendNow();
    assert.equal(busy.status, 409, busy.text);
    assert.deepEqual(busy.json, { message: "It's updating already." });
    const at = Date.now();
    checks[0].writeHead(404).end();
    const empty = await waitStatus(s => s.last?.result === "current" && s.updating === null, "404 is the current release, not a failure");
    assert.deepEqual(empty, { ...expectedBase, last: { at: empty.last.at, result: "current", version }, updating: null });
    assert.ok(empty.last.at >= at && empty.last.at <= Date.now());
    const round = readJSON(state).round;
    assert.deepEqual(await look(), { check: "nothing-newer", at: empty.last.at, problem: undefined }, "nothing to prepare, and it says so");
    await begin(true);
    await until(() => checks.length === 2, "the manual check is in flight");
    checks[1].end(encode(envelope(body, keypair())));
    const refused = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "untrusted release has a saved failure");
    assert.deepEqual(refused.last, { at: refused.last.at, result: "failed", message: "It isn't signed with a key this machine trusts." });
    assert.equal(refused.latest, null);
    assert.deepEqual(await look(), { check: "failed", at: refused.last.at, problem: undefined });
    assert.equal(readJSON(state).round, round);
    await begin(true);
    await until(() => checks.length === 3, "the next manual check is in flight");
    checks[2].end(encode(envelope({ ...body, version: older }, key)));
    const current = await waitStatus(s => s.latest === older && s.last?.result === "current" && s.updating === null, "older signed release does not update");
    assert.deepEqual(current.last, { at: current.last.at, result: "current", version });
    assert.equal((await look()).check, "nothing-newer", "an older release on the feed is nothing newer");
    await begin(true);
    await until(() => checks.length === 4, "fresh signed check is in flight");
    checks[3].end(encode(envelope(body, key)));
    await until(() => packs.length === 1, "pack response is held open");
    const downloading = await waitStatus(s => s.updating === "downloading", "actual pack download is underway");
    assert.equal(downloading.latest, fresh);
    assert.equal((await look()).check, "found");
    assert.equal((await sendNow()).status, 409);
    assert.equal(checks.length, 4);
    assert.equal(packs.length, 1);
    packs[0].end("different bytes from the signed digest");
    const failed = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "damaged signed pack failure is settled");
    assert.deepEqual(failed.last, { at: failed.last.at, result: "failed", message: "The release's files aren't what it says." });
    assert.deepEqual(readJSON(state).last, failed.last);
    await child.stop();
    child = start();
    resident = await child.ready();
    await until(() => checks.length === 5, "the restarted keeper checks immediately");
    const checking = await status();
    assert.deepEqual(checking.last, failed.last);
    assert.equal(checking.updating, "checking");
    checks[4].writeHead(404).end();
    await waitStatus(current => current.updating === null, "the restarted keeper settles its check");
  } finally { await child.stop(); }
});

test("unknown and stopped versions settle a blocked update without contacting the feed", { timeout: 35000 }, async t => {
  const binary = boxBinary();
  const { computer, relay } = await bench(t);
  const here = await computer("Blocked update status");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const key = keypair();
  let fetches = 0;
  const feed = createServer((_req, res) => { fetches++; res.writeHead(404).end(); });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.close(); feed.closeAllConnections(); });
  const url = `http://127.0.0.1:${feed.address().port}/boxes.json`;
  const env = { ...here.env, KUVO_HOME: home, KUVO_TEST_RELEASE_FEED: url, KUVO_TEST_RELEASE_KEY: key.key };
  const child = startBox({ binary, home, relay, env });
  try {
    const resident = await child.ready();
    const begin = async manual => {
      if (manual) {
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
    const stopped = await request(resident, "POST", "kuvo/update", { now: true });
    assert.equal(stopped.status, 409);
    assert.equal(stopped.json.message, "This computer’s box is stopped.");
    assert.equal(readJSON(state).round, round);
    assert.equal(fetches, 0);
  } finally { await child.stop(); }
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

test("an empty release feed is checked on each keeper startup", { timeout: 35000 }, async t => {
  const binary = boxBinary();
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
  await until(() => checks === 2 && readJSON(state).round !== kept, "the restarted keeper checks the empty feed");
  assert.equal((await request(resident, "GET", "kuvo/update")).json.latest, null);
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

test("a sandbox on the current release without an updater is not behind", async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Checking updates");
  const { member, spare, save } = seedPeerSetup(here.home, relay.url, 1, 3);
  for (const seed of [2, 3]) {
    const peer = relay.device(Buffer.alloc(32, 50 + seed));
    t.after(() => peer.leave());
  }
  const { body, key } = box(t);
  const version = "0.8.0-beta.67";
  const release = { ...body, version, launch: "rust", packs: { [target]: body.pack } };
  const selected = `versions/${version}-${body.pack.sha256.slice(0, 12)}`;
  write(path.join(here.home, "active-release"), selected + "/bin");
  write(path.join(here.home, selected, "boxes.json"), encode(envelope(release, key)));
  // A rental announces its installed version even when it runs no feed worker.
  // A second guest with an explicit different build must still be behind.
  const at = Date.now();
  const features = ["rental.guest", "update.fleet", "clients.kind", "messages.send",
    "queue.stop.arriving", "sessions.list", "sessions.start.empty"];
  const guest = extra => ({ at, heard: at, list: [], features, computer: { kuvo: version, version, ...extra } });
  save("run/peer-agents.json", {
    [member.key]: guest({}),
    [spare.key]: guest({ releaseTarget: target, installedSha256: digest("different build") }),
  });
  const child = here.start(boxBinary(), {
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json", KUVO_TEST_RELEASE_KEY: key.key,
  });
  const resident = await child.ready();
  const list = await until(async () => {
    const { json } = await request(resident, "GET", "kuvo/computers");
    return json?.fleetUpdate?.target === version && json;
  }, () => child.log());
  const sandbox = list.computers.find(row => row.key === member.key);
  assert.equal(sandbox.kuvo, version);
  assert.equal(sandbox.reach, "connected");
  assert.deepEqual(list.setupUpdate.behind.map(row => row.key), [spare.key]);
  assert.equal(list.setupUpdate.behindReasons[member.key], undefined);
  assert.match(list.setupUpdate.behindReasons[spare.key], /different build/);
  assert.deepEqual(sandbox.status, { tone: "quiet" });
  assert.equal(sandbox.fleetUpdate.line.phase, "done");
  assert.equal(list.fleetUpdate.done, 2);
});

test("a computer is getting a release ready only while its updater works on it", async t => {
  const { computer } = await bench(t);
  const here = await computer("Studio");
  const { body, key } = box(t);
  const version = "0.8.0-beta.67", next = "0.8.0-beta.68";
  const release = { ...body, version, launch: "rust", packs: { [target]: body.pack } };
  const selected = `versions/${version}-${body.pack.sha256.slice(0, 12)}`;
  write(path.join(here.home, "active-release"), selected + "/bin");
  write(path.join(here.home, selected, "boxes.json"), encode(envelope(release, key)));
  // (It names what it runs only where it was started from that release's own folder.)
  const program = path.join(here.home, selected, "bin", process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box");
  write(program, fs.readFileSync(boxBinary().file), { mode: 0o700 });
  // The next release's pack is held open, then breaks off.
  const packs = [];
  const feed = createServer((req, res) => {
    if (req.url !== "/boxes.json") return packs.push(res);
    const pack = { url: `${url}/pack.tar.gz`, sha256: digest("the next pack") };
    res.end(encode(envelope({ ...release, version: next, pack, packs: { [target]: pack } }, key)));
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const url = `http://127.0.0.1:${feed.address().port}`;
  const child = here.start(boxBinary(program), { KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key });
  const resident = await child.ready();
  const says = async () => (await request(resident, "GET", "kuvo/info")).json;
  const known = await until(async () => {
    const info = await says();
    return packs.length && info.releaseTarget === next && info;
  }, () => child.log());
  assert.equal(known.runningRelease, version);
  assert.equal(known.releaseStep, "getting-ready", "its pack is being downloaded");
  packs[0].writeHead(404).end();
  // The updater stops before its failure reaches the published computer row.
  const idle = await until(async () => {
    if ((await request(resident, "GET", "kuvo/update")).json.updating !== null) return false;
    const info = await says();
    return info.releaseProblem && info;
  }, () => child.log());
  assert.equal(idle.releaseTarget, next, "it still knows which release is next");
  assert.equal(idle.releaseStep, undefined, "the failed download is no longer in progress");
  assert.ok(idle.releaseProblem, "the computer explains why it couldn't get the release");
});

// Main runs the newest release and only listens: each other computer says how it stands itself.
test("a computer behind the newest release is updating only where it says so", async t => {
  const version = "0.8.0-beta.67", older = "0.8.0-beta.66";
  const listing = async (t, says) => {
    const { computer, relay } = await bench(t);
    const here = await computer("Studio");
    const { member, spare, save } = seedPeerSetup(here.home, relay.url, 1, 3);
    for (const seed of [2, 3]) {
      const peer = relay.device(Buffer.alloc(32, 50 + seed));
      t.after(() => peer.leave());
    }
    const { body, key } = box(t);
    const release = { ...body, version, launch: "rust", packs: { [target]: body.pack } };
    const selected = `versions/${version}-${body.pack.sha256.slice(0, 12)}`;
    write(path.join(here.home, "active-release"), selected + "/bin");
    write(path.join(here.home, selected, "boxes.json"), encode(envelope(release, key)));
    const at = Date.now();
    const known = facts => ({ at, heard: at, list: [], features: ["update.fleet"], computer: {
      kuvo: older, version: older, releaseTarget: target, installedSha256: digest("the older build"),
      ...facts(at, { version, sha256: body.pack.sha256 }),
    } });
    save("run/peer-agents.json", { [member.key]: known(says[0]), [spare.key]: known(says[1]) });
    const child = here.start(boxBinary(), {
      KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json", KUVO_TEST_RELEASE_KEY: key.key,
    });
    const resident = await child.ready();
    const list = await until(async () => {
      const { json } = await request(resident, "GET", "kuvo/computers");
      return json?.fleetUpdate?.target === version && json;
    }, () => child.log());
    const rows = [member, spare].map(({ key }) => list.computers.find(row => row.key === key));
    return { list, rows, keys: [member.key, spare.key], states: rows.map(row => row.fleetUpdate.state) };
  };
  const beforeItSaid = () => ({});
  const checked = at => ({ updater: { check: "nothing-newer", checkedAt: at - 300_000 } });
  const found = at => ({ updater: { check: "found", checkedAt: at - 60_000, release: version } });
  const preparing = at => ({ updater: { doing: "preparing", check: "found", checkedAt: at, release: version } });
  const prepared = (at, release) => ({ staged: release, updater: { check: "found", checkedAt: at, release: version } });
  const installing = (at, release) => ({ staged: release, updater: { doing: "installing", check: "found", checkedAt: at, release: version } });

  await t.test("not one that only runs an older version", async t => {
    const { list, rows, keys, states } = await listing(t, [beforeItSaid, checked]);
    assert.deepEqual(states, ["behind", "behind"]);
    assert.notEqual(list.setupUpdate.state, "updating", JSON.stringify(list.setupUpdate));
    assert.notEqual(list.setupUpdate.state, "up-to-date");
    assert.deepEqual(list.setupUpdate.updating, []);
    assert.deepEqual(list.setupUpdate.behind.map(row => row.key).sort(), [...keys].sort());
    assert.deepEqual([list.fleetUpdate.updating, list.fleetUpdate.behind, list.fleetUpdate.done], [0, 2, 1]);
    assert.ok(rows.every(row => row.status.tone === "plain"), "neither is drawn at work");
    // The one that says when it looked has that said of it; the older one, only what's known.
    const { behindReasons } = list.setupUpdate;
    assert.equal(rows[0].updateChecked, undefined);
    assert.ok(rows[1].updateChecked < Date.now());
    assert.notEqual(behindReasons[keys[0]].replace(rows[0].name, ""), behindReasons[keys[1]].replace(rows[1].name, ""));
  });
  await t.test("the ones downloading, preparing or switching, and no other", async t => {
    const { list, rows, keys, states } = await listing(t, [preparing, found]);
    assert.deepEqual(states, ["getting-ready", "behind"]);
    assert.equal(list.setupUpdate.state, "updating");
    assert.deepEqual(list.setupUpdate.updating.map(row => row.key), [keys[0]]);
    assert.deepEqual(rows.map(row => row.status.tone), ["busy", "plain"]);
    assert.equal(list.fleetUpdate.updating, 1);
  });
  await t.test("a prepared one waits, until it switches", async t => {
    const { list, rows, states } = await listing(t, [prepared, checked]);
    assert.deepEqual(states, ["ready", "behind"]);
    assert.equal(list.setupUpdate.state, "ready");
    assert.deepEqual(list.setupUpdate.updating, []);
    assert.ok(rows.every(row => row.status.tone === "plain"));
    const next = await listing(t, [installing, prepared]);
    assert.deepEqual(next.states, ["updating", "ready"]);
    assert.deepEqual(next.rows.map(row => row.status.tone), ["busy", "plain"]);
    assert.equal(next.list.setupUpdate.state, "updating");
  });
});

// The member's updater downloads, then waits to try again: the main hears of each.
test("a computer tells the others when its updater starts and stops", { timeout: 120000 }, async t => {
  const { main, member } = await pairedUpdateComputers(t);
  const { body, key } = box(t);
  const version = "0.8.0-beta.67", next = "0.8.0-beta.68";
  const nextPack = { url: "unset", sha256: digest("the next pack") };
  const release = { ...body, version, launch: "rust", packs: { [target]: body.pack } };
  const install = (home, version, pack, signed) => {
    const selected = `versions/${version}-${pack.sha256.slice(0, 12)}`;
    write(path.join(home, "active-release"), selected + "/bin");
    write(path.join(home, selected, "boxes.json"), encode(signed));
  };
  const packs = [];
  const feed = createServer((req, res) => req.url === "/boxes.json" ? res.end(encode(signedNext)) : packs.push(res));
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  nextPack.url = `http://127.0.0.1:${feed.address().port}/pack.tar.gz`;
  const signedNext = envelope({ ...release, version: next, pack: nextPack, packs: { [target]: nextPack } }, key);
  install(main.home, next, nextPack, signedNext);
  install(member.home, version, body.pack, envelope(release, key));
  const binary = boxBinary();
  const env = { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${feed.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const [leads, follows] = [main.start(binary, env), member.start(binary, env)];
  const resident = await leads.ready();
  await follows.ready();
  let list;
  const heard = state => until(async () => {
    list = (await request(resident, "GET", "kuvo/computers")).json;
    return list.computers.find(row => !row.here)?.fleetUpdate?.state === state;
  }, () => JSON.stringify(list) + follows.log(), 45000);
  await until(() => packs.length, () => follows.log(), 45000);
  await heard("getting-ready");
  assert.equal(list.setupUpdate.state, "updating");
  packs[0].writeHead(404).end();
  await until(async () => {
    list = (await request(resident, "GET", "kuvo/computers")).json;
    return list.setupUpdate.updating?.length === 0;
  }, () => JSON.stringify(list.setupUpdate) + follows.log(), 45000);
  assert.notEqual(list.setupUpdate.state, "updating");
});

test("a member preparing a release prompts the main to check its own signed feed", { timeout: 240000 }, async t => {
  const { main, member } = await pairedUpdateComputers(t);
  const binary = boxBinary();
  for (const peer of [main, member]) write(path.join(peer.home, "bin/box-version"), "0.8.0-beta.1\n");
  // Keep both releases staged so we can observe each preparation independently of the switch.
  const offer = await fixtureReleaseFeed(t, boxPack("0.8.0").bytes, {
    engines: { switchAt: new Date(Date.now() + 3_600_000).toISOString() },
  });
  const key = keypair();
  const body = JSON.parse(Buffer.from(JSON.parse(offer.signed).manifest, "base64"));
  const own = signEnvelope(body, key);
  let checks = 0;
  const channel = createServer((_req, res) => {
    if (++checks === 1) return res.writeHead(404).end();
    res.end(encode(own));
  });
  channel.listen(0, "127.0.0.1");
  await once(channel, "listening");
  t.after(() => { channel.closeAllConnections(); channel.close(); });
  const first = main.start(binary, { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${channel.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key });
  await first.ready();
  const run = name => path.join(main.home, "run", name);
  await until(() => fs.existsSync(run("update.json")) && readJSON(run("update.json")).last?.result === "current", () => first.log());
  assert.equal(checks, 1);
  const second = member.start(binary, offer.updateEnv);
  await second.ready();
  const ready = peer => {
    const file = path.join(peer.home, "run/fleet-ready.json");
    return fs.existsSync(file) && readJSON(file);
  };
  await until(() => ready(member), () => second.log(), firstPreparationMs);
  const prepared = performance.now();
  await until(() => checks === 2 && offer.downloaded() === 2, () => `main feed checks: ${checks}\n${first.log()}`, 15000);
  t.diagnostic(`the main started downloading within ${Math.ceil(performance.now() - prepared)} ms of observing the member ready`);
  await until(() => ready(main), () => first.log(), firstPreparationMs);
  for (const peer of [main, member]) assert.deepEqual(ready(peer), { version: offer.version, sha256: offer.hash });
  assert.deepEqual(JSON.parse(readJSON(run("keeper-feed.json")).envelope), own);
  assert.equal(offer.downloaded(), 2);
  assert.equal(checks, 2);
});

test("newer peer announcements share one early feed check per minute and cannot install a release", { timeout: 90000 }, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Receiving updates");
  const { main, member } = seedPeerSetup(here.home, relay.url, 1);
  const peer = await releaseMailPeer(t, relay, main, 2);
  const run = name => path.join(here.home, "run", name);
  write(path.join(here.home, "bin/box-version"), "0.8.0\n");
  let checks = 0;
  const channel = createServer((_req, res) => { checks++; res.writeHead(404).end(); });
  channel.listen(0, "127.0.0.1");
  await once(channel, "listening");
  t.after(() => { channel.closeAllConnections(); channel.close(); });
  const child = here.start(boxBinary(), {
    KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${channel.address().port}/boxes.json`, KUVO_TEST_RELEASE_KEY: keypair().key,
  });
  const resident = await child.ready();
  await peer.ready();
  await until(() => checks === 1 && fs.existsSync(run("update.json")), () => child.log());
  const announce = async version => {
    peer.announce({ kuvo: version });
    await until(async () => {
      const reply = await request(resident, "GET", "kuvo/computers");
      return reply.json.computers.find(row => row.key === member.key)?.kuvo === version;
    }, () => `missing ${version}\n${child.log()}`);
  };
  await announce("0.8.1");
  await until(() => checks === 2 && !fs.existsSync(run("keeper-checking")), () => child.log());
  for (let i = 2; i <= 12; i++) await announce(`0.8.${i}`);
  await until(() => fs.existsSync(run("keeper-check-peer")), () => child.log());
  assert.equal(fs.statSync(run("keeper-check-peer")).size, 0);
  assert.equal(checks, 2);
  // A person can still check immediately.
  write(run("keeper-check-now"), "");
  await until(() => checks >= 3 && !fs.existsSync(run("keeper-checking")), () => child.log());
  assert.equal(checks, 3);
  assert.equal(fs.existsSync(run("keeper-feed.json")), false);
  assert.equal(fs.existsSync(run("fleet-ready.json")), false);
  assert.equal((await request(resident, "GET", "kuvo/update")).json.version, "0.8.0");
});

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
  // (Their conversations are the coding agents', on the scripted Antigravity.)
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

  // The returning computer must tell its peer that the trial is over before sending work.
  // The relay delivers these packets in order, but their resident actors run independently.
  const returningCall = calls.find(({ to }) => to === main);
  const mainSecret = Buffer.from(readJSON(path.join(main.home, "run/link.json")).key, "base64url");
  const memberPublic = codec.publicOf(returningCall.inFlight.secret);
  const fromReturning = () => relay.delivered.flatMap(({ from, to, payload }) => {
    if (!from.equals(returningCall.inFlight.packet.from) || !to.equals(returningCall.inFlight.packet.to)) return [];
    const packet = codec.readFrame(payload);
    if (packet?.kind !== codec.Frame.mail) return [];
    return [JSON.parse(codec.openOneWay(packet.body, mainSecret, memberPublic).payload)];
  });
  // The keeper owns confirmation. Publish its saved result and let the resident observe it.
  const sentBefore = fromReturning().length;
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
  await until(() => fromReturning().slice(sentBefore).some(value => value.call?.id === returningCall.id),
    "the returning resident should send its saved call after confirmation");
  const sent = fromReturning();
  const confirmed = announcedBy(sent).findIndex((agents, at) => at >= sentBefore && agents?.computer?.kuvo === body.version && !agents.computer.switching);
  const firstCall = sent.findIndex((value, at) => at >= sentBefore && value.call);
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

// A computer that comes back on runs its release repair as it starts; a release it prepares in the
// same moment meets the repair's hold on the staging files. That's no failure: it waits, then goes on.
test("a release prepared while the staging files are held is tried again by itself, not left failed", {
  timeout: 90000, skip: process.platform === "win32" || !fs.existsSync("/usr/bin/python3"),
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

test("the computers list keeps the update visible from trial to settlement", { timeout: 45000 }, async t => {
  const binary = boxBinary();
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
    [true, "switching", "switching", `Switching to ${version} · 0 of 1 done`, "Standalone is switching versions.", "Standalone is switching versions."]);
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

test("a machine without the app refuses a stop only the app would end", async t => {
  const { computer } = await bench(t);
  const here = await computer("stop-machine", undefined, folder => {
    privateWindowsHome(path.join(folder, "box"));
    return {};
  });
  const ready = await here.start().ready();
  const answer = await request(ready, "POST", "kuvo/box/stop", {});
  assert.equal(answer.status, 409, answer.text);
  assert.deepEqual(answer.json, { message: "Kuvo is stopped this way only where its app can start it again." });
  assert.equal(fs.existsSync(path.join(here.home, "run/paused")), false);
});

test("an unusable signed Rust executable leaves the earlier release and agent in place", t => {
  const binary = boxBinary();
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
    [`bin/${executable}`]: fs.readFileSync(releaseProgram(binary)),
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
  if (!target) return t.skip("This platform has no Rust release pack.");
  // (None of this computer's own coding agents: the box runs the ones it finds, and they make their
  // own folders in the account, where this case allows nothing new.)
  if (process.platform !== "win32") Object.assign(env, { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", KUVO_TEST_PATH_ONLY: "1" });
  const executable = process.platform === "win32" ? "bin/kuvo-box.exe" : "bin/kuvo-box";
  const packRoot = path.join(release, "source");
  const version = "0.8.0";
  const runtime = windowsRuntimeFiles(binary);
  const members = { [executable]: fs.readFileSync(releaseProgram(binary)), "bin/box-version": Buffer.from(version + "\n"), ...runtime };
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
  // Shareable Rust releases carry a separately signed transition manifest.
  // This case only stages the native target, so the bridge's bytes are a
  // fixture; they must nevertheless satisfy the real signing command.
  const bridgeVersion = "0.8.0-beta.49";
  const bridgeName = `box-${bridgeVersion}.tar.gz`;
  fs.copyFileSync(legacy, path.join(release, bridgeName));
  const bridgeEnvelope = path.join(release, "bridge.json");
  write(bridgeEnvelope, encode(signEnvelope({ kuvo: "box/1", version: bridgeVersion,
    engine: body.engine, spreads: true, pack: { url: `https://example.invalid/${bridgeName}`,
      sha256: body.pack.sha256, size: fs.statSync(legacy).size } }, key)));
  const signer = fileURLToPath(new URL("../../scripts/sign-box.mjs", import.meta.url));
  const entries = Object.values(targets).flatMap(name => [
    "--target", name, name === target ? file : legacy, `https://example.invalid/${name === target ? "target" : name}.tar.gz`,
  ]);
  const signing = spawnSync(process.execPath, [
    signer, version, legacy, body.pack.url, metadata, ...entries, "--bridge", bridgeEnvelope,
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

// The old resident is a stand-in that never processes setup mail or update
// requests. The native keeper and signed replacement are real.
test("the independent keeper follows the signed switch time despite a silent resident", { timeout: 180000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Uses a Unix stand-in resident");
  const { home, release, key, body, env } = box(t);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const initial = "versions/0.8.0-beta.1-000000000000/bin";
  write(path.join(home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.1", launch: "rust" }));
  write(path.join(home, initial, "kuvo-box"), "#!/bin/sh\ntrap '' TERM\nexec /bin/sleep 86400\n", { mode: 0o700 });
  const control = (...args) => {
    const run = spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
    assert.equal(run.status, 0, run.error?.message ?? run.stderr);
  };
  control("select", initial);
  let version = "0.8.0";
  const source = path.join(release, "silent-resident-pack");
  const program = fs.readFileSync(releaseProgram(binary));
  write(path.join(source, "bin/kuvo-box"), program, { mode: 0o700 });
  const packFor = version => {
    write(path.join(source, "bin/box-version"), version + "\n");
    write(path.join(source, "box.json"), encode({
      kuvo: "box/1", version, launch: "rust", engine: body.engine,
      files: { "bin/kuvo-box": digest(program), "bin/box-version": digest(version + "\n") },
    }));
    const archive = path.join(release, "silent-resident.tar");
    const packed = spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
    assert.equal(packed.status, 0, packed.stderr);
    return gzipSync(fs.readFileSync(archive), { level: 1 });
  };
  let pack = packFor(version);
  let hash = digest(pack);
  let signed, available = true;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json" && available) res.end(encode(signed));
    else if (req.url === "/box.tar.gz") res.end(pack);
    else res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const base = "http://127.0.0.1:" + feed.address().port;
  const switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const signRelease = () => envelope({ ...body, version, launch: "rust", switchAt,
    packs: { [target]: { url: base + "/box.tar.gz", sha256: hash } },
  }, key);
  signed = signRelease();
  const keeperEnv = { ...env, KUVO_TEST_RELEASE_FEED: base + "/boxes.json", KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" };
  const keeperProgram = process.env.KUVO_CONFORMANCE_KEEPER_BIN;
  const startKeeper = () => keeperProgram
    ? launch(keeperProgram, [], keeperEnv, home)
    : launch(binary.file, ["keep"], keeperEnv, home);
  let keeper = startKeeper();
  const deadline = path.join(home, "run/keeper-feed.json");
  const ready = path.join(home, "run/fleet-ready.json");
  const selector = path.join(home, "active-release");
  try {
    await until(() => fs.existsSync(ready) && fs.existsSync(deadline) && fs.existsSync(path.join(home, "run/keeper-resident.json")),
      () => "the keeper should prepare without resident cooperation: " + keeper.log(), 90000);
    assert.deepEqual(readJSON(ready), { version, sha256: hash });
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    assert.equal(fs.existsSync(path.join(home, "run/keeper-switch.json")), false);
    // A newer release is staged but cannot bypass the signed time.
    version = "0.8.1";
    pack = packFor(version);
    hash = digest(pack);
    signed = signRelease();
    write(path.join(home, "run/keeper-check-now"), "");
    await until(() => {
      try { return readJSON(ready).sha256 === hash; } catch { return false; }
    }, "the keeper prepares the newer eligible release", 90000);
    assert.equal(JSON.parse(Buffer.from(JSON.parse(readJSON(deadline).envelope).manifest, "base64")).switchAt, switchAt);
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    // Restart while the signed release is cached and its feed is unavailable.
    control("off");
    await until(() => keeper.child.exitCode !== null, () => keeper.log(), 15000);
    await keeper.stop();
    const clock = readJSON(deadline);
    available = false;
    fs.rmSync(path.join(home, "run/off"));
    keeper = startKeeper();
    const worker = path.join(home, "run/keeper-resident.json");
    const oldWorker = await until(() => {
      if (!fs.existsSync(worker)) return false;
      const record = readJSON(worker);
      return record.release === initial && record;
    }, "the restarted keeper still runs the old silent resident", 15000);
    assert.deepEqual(readJSON(deadline), clock, "the signed schedule survives a keeper restart and an empty feed");
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    const clockFile = path.join(home, "run/test-keeper-clock.json");
    const switchBegan = performance.now();
    write(clockFile, encode(Date.parse(switchAt) - Date.now() + 1000));
    const selected = "versions/" + version + "-" + hash.slice(0, 12) + "/bin";
    await until(async () => {
      if (fs.readFileSync(selector, "utf8") !== selected || fs.existsSync(path.join(home, "run/previous"))) return false;
      try {
        const reply = await request(readJSON(path.join(home, "run/serve.json")), "GET", "kuvo/info");
        return reply.status === 200;
      } catch { return false; }
    }, () => "the keeper should restart on the eligible release: " + keeper.log(), 90000);
    assert.equal(fs.existsSync(path.join(home, "run/keeper-switch.json")), false);
    assert.notDeepEqual(readJSON(worker).identity, oldWorker.identity);
    const elapsed = Math.round(performance.now() - switchBegan);
    assert.ok(elapsed < keeperTrialMs, "the hung old resident must not exhaust the new release's trial");
    t.diagnostic("signed switch with an unresponsive resident confirmed in " + elapsed + " ms");
  } finally {
    try {
      control("off");
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
        () => "the keeper should finish stopping the resident: " + keeper.log(), 15000);
    } finally { await keeper.stop(); }
  }
});

// The rescue tick must not need the keeper it is recovering. Keep a real
// signed candidate staged, suspend the old keeper (not the resident), advance
// the fixture lease and release clocks and invoke the OS job's entrypoint.
test("rescue takes over an expired live keeper lease and switches without its help", { timeout: 150000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Unix process suspension and rescue entrypoint");
  const { home, release, body, env } = box(t);
  const run = path.join(home, "run");
  const initial = "versions/0.8.0-beta.57-111111111111/bin";
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, initial, "../box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.57", launch: "rust", engine: body.engine }));
  const native = fs.readFileSync(releaseProgram(binary));
  write(path.join(home, initial, "kuvo-box"), native, { mode: 0o700 });
  write(path.join(home, initial, "box-version"), "0.8.0-beta.57\n");
  write(path.join(home, "active-release"), initial);
  const source = path.join(release, "next");
  const files = { "bin/kuvo-box": native, "bin/box-version": "0.8.0\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version: "0.8.0", launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(release, "next.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { timeout: 15000 }).status, 0);
  const switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar), { level: 1 }), { engines: { switchAt } });
  const keeperEnv = { ...env, ...offer.updateEnv, KUVO_TEST_LEASE_CLOCK: "1", KUVO_TEST_KEEPER_CLOCK: "1" };
  const old = launch(binary.file, ["keep"], keeperEnv, home);
  let rescued;
  try {
    const ready = path.join(run, "fleet-ready.json");
    const lease = path.join(run, ".keeper.lock.owner.json");
    const owner = await until(() => {
      try {
        const record = readJSON(lease);
        return readJSON(ready).sha256 === offer.hash && record.identity.pid === old.child.pid && record;
      } catch { return false; }
    }, () => old.log(), 90000);
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), initial);
    process.kill(old.child.pid, "SIGSTOP");
    write(path.join(run, "test-keeper-lease-clock.json"), encode(61000));
    write(path.join(run, "test-keeper-clock.json"), encode(Date.parse(switchAt) - Date.now() + 1000));
    const began = performance.now();
    const keeperProgram = process.env.KUVO_CONFORMANCE_KEEPER_BIN || binary.file;
    rescued = launch(keeperProgram, ["keep", "rescue"], keeperEnv, home);
    const expected = `versions/${offer.version}-${offer.hash.slice(0, 12)}/bin`;
    await until(async () => {
      try {
        if (fs.readFileSync(path.join(home, "active-release"), "utf8").trim() !== expected || fs.existsSync(path.join(run, "previous"))) return false;
        if (readJSON(lease).identity.pid !== rescued.child.pid) return false;
        return (await request(readJSON(path.join(run, "serve.json")), "GET", "kuvo/info")).status === 200;
      } catch { return false; }
    }, () => old.log() + rescued.log(), keeperTrialMs);
    assert.equal((await old.exited).signal, "SIGKILL");
    assert.notDeepEqual(readJSON(lease).identity, owner.identity);
    t.diagnostic("rescue reclaimed the hung keeper and confirmed the release in " + Math.round(performance.now() - began) + " ms");
  } finally {
    try {
      if (rescued) {
        const stopped = spawnSync(binary.file, ["keep", "off"], { env: keeperEnv, cwd: home, timeout: 20000 });
        assert.equal(stopped.status, 0, stopped.stderr?.toString());
        await until(() => rescued.child.exitCode !== null || rescued.child.signalCode !== null, () => rescued.log(), 15000);
      }
    } finally { await rescued?.stop(); await old.stop(); }
  }
});

// A signed, valid executable passes preparation but never answers as a resident.
// The keeper must restore the real earlier resident and retain its failure verdict.
test("a scheduled release that never answers rolls back and its repeated offer stays refused", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Unix health-failure stand-in");
  const { home, release, body, env } = box(t);
  const run = path.join(home, "run");
  const initial = "versions/0.8.0-beta.57-111111111111/bin";
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, initial, "../box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.57", launch: "rust", engine: body.engine }));
  write(path.join(home, initial, "kuvo-box"), fs.readFileSync(releaseProgram(binary)), { mode: 0o700 });
  write(path.join(home, initial, "box-version"), "0.8.0-beta.57\n");
  write(path.join(home, "active-release"), initial);
  const work = path.join(home, "workspace/notes.txt");
  write(work, "Keep my work\n");
  const source = path.join(release, "unhealthy");
  const program = "#!/bin/sh\nif [ \"$1\" = selftest ]; then echo ok; exit 0; fi\nexec /bin/sleep 86400\n";
  const files = { "bin/kuvo-box": program, "bin/box-version": "0.8.0\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version: "0.8.0", launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(release, "unhealthy.tar");
  const made = spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { encoding: "utf8", timeout: 15000 });
  assert.equal(made.status, 0, made.stderr);
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar)), { holdPack: true });
  const keeperEnv = { ...env, ...offer.updateEnv };
  const keeper = launch(binary.file, ["keep"], keeperEnv, home);
  const active = () => fs.readFileSync(path.join(home, "active-release"), "utf8").trim();
  const health = earlier => until(async () => {
    try {
      const record = readJSON(path.join(run, "serve.json"));
      if (record.pid === earlier) return false;
      return (await request(record, "GET", "kuvo/info", undefined, {}, 1000)).status === 200 && record;
    } catch { return false; }
  }, () => keeper.log(), 30000);
  try {
    const before = await health();
    assert.equal(active(), initial);
    await until(() => offer.downloaded() > 0, () => keeper.log());
    offer.releasePack();
    const selected = `versions/${offer.version}-${offer.hash.slice(0, 12)}/bin`;
    await until(() => active() === selected, () => keeper.log(), 30000);
    const began = performance.now();
    await until(() => active() === initial && !fs.existsSync(path.join(run, "previous")), () => keeper.log(), 135000);
    const after = await health(before.pid);
    t.diagnostic("automatic rollback and healthy resident in " + Math.round(performance.now() - began) + " ms");
    assert.equal(fs.readFileSync(work, "utf8"), "Keep my work\n");
    const status = async () => (await request(after, "GET", "kuvo/update")).json;
    const failed = (await status()).last;
    assert.deepEqual([failed.result, failed.from, failed.to], ["failed", "0.8.0-beta.57", "0.8.0"]);
    assert.match(failed.message, /120 seconds|didn.t run well/);
    const checked = readJSON(path.join(run, "update.json")).checked;
    write(path.join(run, "keeper-check-now"), "");
    await until(() => readJSON(path.join(run, "update.json")).checked > checked, "the keeper checked the unchanged feed again");
    assert.deepEqual((await status()).last, failed);
    assert.equal(active(), initial);
    assert.equal(offer.downloaded(), 1, "a refused digest must not be staged again");
  } finally {
    const stopped = spawnSync(binary.file, ["keep", "off"], { env: keeperEnv, cwd: home, encoding: "utf8", timeout: 20000 });
    try {
      assert.equal(stopped.status, 0, stopped.stderr);
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null, () => keeper.log(), 15000);
    } finally { await keeper.stop(); }
  }
});

// Two real computers can update independently, including an earlier released
// resident which still speaks the old peer protocol. The only release source
// is the signed feed; the delayed pack models readiness after switchAt.
test("scheduled keepers switch independently with a mixed earlier released resident", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const older = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (process.platform === "win32" || !older) return t.skip("Requires the earlier released Unix Rust executable");
  const { computer, leases, relay } = await bench(t);
  const [main, member] = await Promise.all([computer("Studio"), computer("Lab")]);
  const initialMain = main.start();
  const before = main.connect(await initialMain.ready());
  const setup = await before("GET", "kuvo/setup");
  const invite = await before("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "the main holds its lease");
  assert.equal((await member.join(invite.json.code)).code, 0);
  await until(async () => (await before("GET", "kuvo/setup")).json.computers.length === 2, "both computers enrolled");
  await initialMain.stop();

  const version = "0.8.0", previous = "0.8.0-beta.57", engine = "2.2.6";
  const initial = `versions/${previous}-000000000000/bin`;
  const source = path.join(main.env.HOME, "scheduled-pack");
  const native = fs.readFileSync(releaseProgram(binary));
  const contents = { "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n") };
  for (const [file, bytes] of Object.entries(contents)) write(path.join(source, file), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine,
    files: Object.fromEntries(Object.entries(contents).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(main.env.HOME, "scheduled.tar");
  assert.equal(spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const pack = gzipSync(fs.readFileSync(archive), { level: 1 }), hash = digest(pack);
  const key = keypair(), switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const held = [];
  let downloads = 0, releaseHeld = false, signed;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") return res.end(encode(signed));
    if (req.url === "/pack.tar.gz") {
      if (++downloads === 1 || releaseHeld) return res.end(pack);
      held.push(res);
    } else res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const url = "http://127.0.0.1:" + feed.address().port;
  const descriptor = { url: url + "/pack.tar.gz", sha256: hash };
  signed = envelope({ kuvo: "box/1", version, engine, launch: "rust", spreads: true,
    switchAt, pack: descriptor, packs: { [target]: descriptor } }, key);
  const keepers = new Map();
  const selected = `versions/${version}-${hash.slice(0, 12)}/bin`;
  const active = peer => fs.readFileSync(path.join(peer.home, "active-release"), "utf8");
  const ready = peer => {
    try { return readJSON(path.join(peer.home, "run/fleet-ready.json")).sha256 === hash; }
    catch { return false; }
  };
  const confirmed = peer => active(peer) === selected && !fs.existsSync(path.join(peer.home, "run/previous"));
  const env = peer => ({ ...peer.env, KUVO_HOME: peer.home,
    KUVO_TEST_RELEASE_FEED: url + "/boxes.json", KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" });
  const control = (peer, ...args) => {
    const result = spawnSync(binary.file, ["keep", ...args], { env: env(peer), cwd: peer.home, encoding: "utf8", timeout: 15000 });
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
  };
  const start = peer => {
    const keeper = launch(binary.file, ["keep"], env(peer), peer.home);
    keepers.set(peer, keeper);
  };
  for (const peer of [main, member]) {
    write(path.join(peer.home, initial, "kuvo-box"), peer === member ? fs.readFileSync(older) : native, { mode: 0o700 });
    write(path.join(peer.home, initial, "box-version"), previous + "\n");
    write(path.join(peer.home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine }));
    control(peer, "select", initial);
  }
  const diagnostics = () => [...keepers.values()].map(keeper => keeper.log()).join("\n");
  try {
    start(main);
    await until(() => ready(main), diagnostics, firstPreparationMs);
    assert.equal(active(main), initial);
    start(member);
    await until(() => held.length > 0, "the member's pack is still downloading", firstPreparationMs);
    const reached = async (peer, name) => {
      try {
        const answer = await request(readJSON(path.join(peer.home, "run/serve.json")), "GET", "kuvo/computers");
        return answer.json.computers.find(row => row.name === name)?.reach === "connected";
      } catch { return false; }
    };
    await until(async () => await reached(main, "Lab") && await reached(member, "Studio"),
      "the current and released residents coexist", 30000);
    assert.equal(active(main), initial);
    assert.equal(active(member), initial);
    assert.equal(ready(member), false);
    const offset = Date.parse(switchAt) - Date.now() + 1000;
    for (const peer of [main, member]) write(path.join(peer.home, "run/test-keeper-clock.json"), encode(offset));
    await until(() => confirmed(main), diagnostics, keeperTrialMs);
    assert.equal(active(member), initial, "a slow member does not hold up the other computer");
    assert.equal(ready(member), false);
    releaseHeld = true;
    for (const response of held) response.end(pack);
    await until(() => confirmed(member), diagnostics, releaseReturnMs);
    assert.equal(active(main), selected);
    for (const peer of [main, member]) {
      assert.equal(fs.existsSync(path.join(peer.home, "run/keeper-switch.json")), false);
      if (peer === main) assert.equal(fs.existsSync(path.join(peer.home, "run/fleet-stage-clock.json")), false);
    }
  } finally {
    releaseHeld = true;
    for (const response of held) if (!response.writableEnded) response.end(pack);
    const cleanup = await Promise.allSettled([...keepers].map(async ([peer, keeper]) => {
      try {
        control(peer, "off");
        await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null, diagnostics, 15000);
      } finally { await keeper.stop(); }
    }));
    const failed = cleanup.find(result => result.status === "rejected");
    if (failed) throw failed.reason;
  }
});

// Releases before the independent updater (beta.60 and earlier) learn a release from their main
// computer, not from its channel. Once the main runs this build it sends no packs, only what it runs.
// Later releases no longer follow that offer: they must take the signed release from their own feed.
for (const legacy of [true, false]) test(legacy
  ? "a released computer that was off while its main updated takes the release its main runs"
  : "a released independent updater that returns after its main updated switches from its own feed",
{ timeout: 300000 }, async t => {
  const binary = boxBinary();
  const variable = legacy ? "KUVO_CONFORMANCE_BETA60_BOX_BIN" : "KUVO_CONFORMANCE_PREVIOUS_BOX_BIN";
  const older = process.env[variable];
  if (process.platform === "win32" || !older) return t.skip(`Supply the released Unix Rust executable in ${variable}.`);
  const { main, member } = await pairedUpdateComputers(t);
  const version = "0.8.0", previous = legacy ? "0.8.0-beta.60" : "0.8.0-beta.63", engine = "2.2.6";
  const initial = `versions/${previous}-000000000000/bin`;
  const native = fs.readFileSync(releaseProgram(binary));
  const source = path.join(main.env.HOME, "pack");
  const contents = { "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n") };
  for (const [file, bytes] of Object.entries(contents)) write(path.join(source, file), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine,
    files: Object.fromEntries(Object.entries(contents).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(main.env.HOME, "pack.tar");
  assert.equal(spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(archive), { level: 1 }));
  // The returning computer's own channel initially names nothing newer.
  let feedAvailable = false, feedChecks = 0, firstMemberOfferDownloads;
  const empty = createServer((_req, res) => {
    feedChecks++;
    if (feedAvailable) {
      firstMemberOfferDownloads ??= offer.downloaded();
      res.end(offer.signed);
    } else res.writeHead(404).end();
  });
  empty.listen(0, "127.0.0.1");
  await once(empty, "listening");
  t.after(() => { empty.closeAllConnections(); empty.close(); });
  const selected = `versions/${version}-${offer.hash.slice(0, 12)}/bin`;
  const env = peer => ({ ...peer.env, KUVO_HOME: peer.home, ...offer.updateEnv,
    ...(peer === member && { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${empty.address().port}/boxes.json` }) });
  const program = peer => peer === member ? older : binary.file;
  const control = (peer, ...args) => spawnSync(program(peer), ["keep", ...args], { env: env(peer), cwd: peer.home, encoding: "utf8", timeout: 30000 });
  const active = peer => fs.readFileSync(path.join(peer.home, "active-release"), "utf8").trim();
  const confirmed = peer => active(peer) === selected && !fs.existsSync(path.join(peer.home, "run/previous"));
  for (const peer of [main, member]) {
    write(path.join(peer.home, initial, "kuvo-box"), peer === member ? fs.readFileSync(older) : native, { mode: 0o700 });
    write(path.join(peer.home, initial, "box-version"), previous + "\n");
    write(path.join(peer.home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine }));
    const chosen = control(peer, "select", initial);
    assert.equal(chosen.status, 0, chosen.stderr);
  }
  const keepers = new Map();
  const start = peer => keepers.set(peer, launch(program(peer), ["keep"], env(peer), peer.home));
  const diagnostics = () => [...keepers].map(([peer, keeper]) => [keeper.log(), ...["update.json", "fleet-cannot.json", "serve.log"].map(name => {
    const file = path.join(peer.home, "run", name);
    return fs.existsSync(file) ? `${name}: ${fs.readFileSync(file, "utf8").slice(-2000)}` : `${name}: none`;
  })].join("\n")).join("\n---\n");
  try {
    start(main);
    await until(() => confirmed(main), diagnostics, releaseReturnMs);
    assert.equal(active(member), initial);
    const initialDownloads = offer.downloaded();
    assert.ok(initialDownloads >= 1, "the main fetched its signed pack");
    // Model the empty hint a newer resident can leave beside an older keeper.
    const hint = path.join(member.home, "run/keeper-check-peer");
    if (!legacy) write(hint, "");
    const back = performance.now();
    start(member);
    if (!legacy) {
      // Its main is up, but the returning independent updater has not yet reached
      // a signed offer of its own. A peer's advertised version is not permission to install.
      let checked, seen;
      await until(async () => {
        if (!feedChecks) return false;
        try {
          // A 404 means there is no release in the channel, not a failed check.
          checked = readJSON(path.join(member.home, "run/update.json")).last;
          const answer = await request(readJSON(path.join(member.home, "run/serve.json")), "GET", "kuvo/computers");
          seen = answer.json.computers?.find(row => row.name === "Main");
          return checked?.result === "current" && checked.version === previous
            && seen?.reach === "connected" && seen.kuvo === version;
        } catch { return false; }
      }, () => `Feed checks: ${feedChecks}, last check: ${JSON.stringify(checked)}, main: ${JSON.stringify(seen)}\n${diagnostics()}`, 30000);
      assert.equal(active(member), initial);
      assert.equal(feedChecks, 1, "the released keeper keeps its own schedule");
      assert.equal(fs.statSync(hint).size, 0);
      assert.equal(offer.downloaded(), initialDownloads, "the returning computer does not follow its main's offer");
      feedAvailable = true;
      write(path.join(member.home, "run/keeper-check-now"), "");
    }
    await until(() => confirmed(member), diagnostics, releaseReturnMs);
    if (!legacy) assert.equal(firstMemberOfferDownloads, initialDownloads,
      "the member received its own signed manifest before downloading its pack");
    t.diagnostic(`the returning computer updated in ${Math.round(performance.now() - back)} ms`);
    assert.ok(offer.downloaded() > initialDownloads, "each computer fetched the signed pack itself");
    const serving = readJSON(path.join(member.home, "run/serve.json"));
    assert.equal((await request(serving, "GET", "kuvo/update")).json.version, version);
  } finally {
    for (const [peer, keeper] of keepers) {
      control(peer, "off");
      await keeper.stop();
    }
  }
});

// A computer whose own feed check fails is up to date while it runs the newest version any of its
// computers has; once another has a newer one it can't update, saying why its check failed, on
// itself and on the other computer; and that goes by itself once it no longer applies (#5677).
// The same for the main computer and a member.
for (const isolated of ["Member", "Main"]) test(`${isolated === "Main" ? "the main computer" : "a member"} whose feed check fails can't update only while another computer has a newer version`, { timeout: 90000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Uses the Rust keeper's file clock");
  const { main, member } = await pairedUpdateComputers(t);
  const [cut, other] = isolated === "Main" ? [main, member] : [member, main];
  const key = keypair();
  let reachable = false;
  const feed = createServer((req, res) => res.writeHead(req.url === "/cut" && !reachable ? 403 : 404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const url = "http://127.0.0.1:" + feed.address().port;
  const runs = (peer, version) => write(path.join(peer.home, "bin/box-version"), version + "\n");
  for (const peer of [main, member]) runs(peer, "0.8.0-beta.1");
  const opts = peer => ({ KUVO_TEST_RELEASE_FEED: url + (peer === cut ? "/cut" : "/other"),
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" });
  const a = main.start(binary, opts(main)), b = member.start(binary, opts(member));
  const [mainRecord, memberRecord] = await Promise.all([a.ready(), b.ready()]);
  const cutRecord = cut === main ? mainRecord : memberRecord;
  let [otherBox, otherRecord] = cut === main ? [b, memberRecord] : [a, mainRecord];
  // (A computer on another version is one that switched: its box started again on it.)
  const switches = async version => {
    runs(other, version);
    await otherBox.stop();
    otherBox = other.start(binary, opts(other));
    otherRecord = await otherBox.ready();
  };
  const record = path.join(cut.home, "run/keeper-feed-failure.json");
  await until(() => fs.existsSync(record), "the first feed refusal is recorded");
  assert.equal(readJSON(record).unreachable, false);
  write(path.join(cut.home, "run/test-keeper-clock.json"), encode(11 * 60000));
  write(path.join(cut.home, "run/keeper-check-now"), "");
  await until(() => readJSON(record).unreachable, "the keeper records prolonged feed loss");
  assert.deepEqual(readJSON(record).cause, { kind: "answer", status: 403 });
  // Running the newest version any of its computers has: up to date, whatever its check says.
  let seen = {};
  const last = async () => (seen.last = (await request(cutRecord, "GET", "kuvo/update")).json.last);
  assert.notEqual((await last())?.result, "failed", JSON.stringify(await last()));
  // Another computer has a newer version: it can't update, and says why, here and there.
  const warning = `Kuvo's release feed answered ${isolated} with an error (403), so it can't update yet. It tries again by itself.`;
  const row = async () => (seen.row = (await request(otherRecord, "GET", "kuvo/computers")).json.computers.find(row => row.name === isolated)?.fleetUpdate);
  const said = why => () => `${why}: ${JSON.stringify(seen)}`;
  const warned = async () => (await last())?.message === warning && (await row())?.reason === warning;
  await switches("0.8.0-beta.2");
  await until(warned, said("It never said it can't update"), 30000, 100);
  // That computer goes back: up to date again, by itself.
  await switches("0.8.0-beta.1");
  await until(async () => (await last())?.result !== "failed" && (await row())?.reason !== warning,
    said("It still said it can't update"), 30000, 100);
  // A newer version again, then its feed answers: the warning goes.
  await switches("0.8.0-beta.2");
  await until(warned, said("It never said it can't update again"), 30000, 100);
  reachable = true;
  write(path.join(cut.home, "run/keeper-check-now"), "");
  await until(() => !fs.existsSync(record), "restoring feed access clears the warning");
  await until(async () => (await row())?.reason !== warning, "the peer's warning clears");
});

function referenceMailCodec(t) {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  return loadWire(path.join(root, "box"), isolatedEnv(root));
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


// Rehearse a real predecessor-to-candidate switch with held agents. The native keeper publishes the same handover marker as the
// shell updater (a bare manual stop --switch would not publish that marker).
test("a member starts after switching releases with a long Outputs history and held turns", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const predecessor = process.env.KUVO_CONFORMANCE_BETA56_BOX_BIN;
  if (process.platform === "win32" || !predecessor) {
    return t.skip("Supply released beta.56 in KUVO_CONFORMANCE_BETA56_BOX_BIN (the fixture uses its pre-strict Outputs index).");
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
  const tools = path.join(member.env.HOME, "tools");
  for (const name of ["launchctl", "caffeinate"]) write(path.join(tools, name), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  const codexBin = standInCodex(member.env.HOME);
  const codexSession = "ses_codex_held";
  const claudeSession = "ses_claude_held";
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
    t.diagnostic("new resident confirmed in " + elapsed + " ms, PID " + second.pid + "\n" + log());
  } finally {
    control("off");
    await keeper.stop();
    await stopFixtureHolders(home);
  }
});

test("resident-info explains which step a non-answering release reached", async t => {
  const binary = boxBinary();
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
  if (process.platform === "win32") {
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
      encoding: "utf8", timeout: 30000,
    });
    // The guard also exits 1 on SIGTERM if the test times out before it writes the refusal.
    assert.ifError(judged.error);
    assert.equal(judged.status, 1, judged.stdout + judged.stderr);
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

// Without the link's keys Kuvo can't start, so only they are said to be why it went back.
for (const [item, blamed] of [["phone-link/key", true], ["vault/files", false]]) test(`a Mac's trial waits while its Keychain is locked or it sleeps, then ends with what its Helper was refused (${item})`, async t => {
  if (process.platform !== "darwin") return t.skip("Only a Mac's own Kuvo has a Helper.");
  const binary = boxBinary();
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code"), run = path.join(home, "run");
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", "2.2.6");
  const previous = "versions/0.8.0-000000000000/bin", selected = "versions/0.8.1-123456789abc/bin";
  const asked = path.join(root, "asked"), times = path.join(root, "times");
  for (const relative of [previous, selected]) {
    write(path.join(home, relative, "kuvo-start"), starter, { mode: 0o700 });
    write(path.join(home, relative, "..", "box.json"), '{"launch":"rust"}');
    fs.symlinkSync(releaseProgram(binary), path.join(home, relative, "kuvo-box"));
    // Asked twenty times (200 seconds), the Keychain is locked; then it's open, and refuses the Helper.
    write(path.join(home, relative, "Kuvo Helper.app/Contents/MacOS/Kuvo Helper"), `#!/bin/sh
[ "$1 $2 $3 $4" = "keys readable --home ${home}" ] || exit 2
echo asked >>"${asked}"
if [ "$(wc -l <"${asked}")" -le 20 ]; then echo '{"locked":true,"refused":{"${item}":-25308}}'; exit 3; fi
echo '{"locked":false,"refused":{"${item}":-25293}}'; exit 1
`, { mode: 0o700 });
  }
  write(path.join(home, "box/kind"), "mac\n");
  fs.symlinkSync(selected, path.join(home, "bin"));
  const keep = path.join(home, "bin/kuvo-start");
  write(path.join(run, "previous"), previous + "\n");
  const tools = path.join(root, "tools");
  // Ten seconds pass between looks, but for once, when the Mac slept for an hour.
  write(path.join(tools, "date"), `#!/bin/sh
echo >>"${times}"; n=$(wc -l <"${times}"); at=$((1000 + n * 10)); [ "$n" -lt 26 ] || at=$((at + 3600)); echo "$at"
`, { mode: 0o700 });
  for (const quiet of ["sleep", "sync"]) write(path.join(tools, quiet), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  // A keeper whose parent is the Helper that started it.
  const helper = launch("/bin/sh", ["-c", '"$1" -e "setInterval(() => {}, 1000)" "$2" keep & echo $! >"$3"; trap "kill $!" TERM; wait',
    path.join(home, "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"), process.execPath, keep, path.join(run, "box.pid")], env, home);
  const recorded = () => { try { return fs.readFileSync(path.join(run, "box.pid"), "utf8").trim(); } catch { return ""; } };
  try {
    await until(() => recorded() && spawnSync("/bin/ps", ["-ww", "-o", "command=", "-p", recorded()], {
      encoding: "utf8",
    }).stdout?.includes(keep), "the stand-in keeper must own the trial");
    const judged = spawnSync("/bin/sh", [keep, "start-guard", selected, recorded()], {
      cwd: home, env: { ...env, PATH: `${tools}:${env.PATH}` }, encoding: "utf8", timeout: 60000,
    });
    assert.ifError(judged.error);
    assert.equal(judged.status, 0, judged.stdout + judged.stderr);
    assert.equal(judged.stderr.match(/Keychain is locked/g)?.length, 1, judged.stderr);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), previous);
    assert.equal(fs.existsSync(path.join(run, "previous")), false);
    // Two minutes of its own after the Keychain opened, the hour asleep not among them.
    const refused = fs.readFileSync(asked, "utf8").trim().split("\n").length - 20;
    assert.ok(refused >= 10 && refused <= 13, `${refused} looks after it was unlocked\n${judged.stderr}`);
    assert.match(fs.readFileSync(path.join(run, "update-cannot"), "utf8"), / 0\.8\.1 123456789abc\n$/);
    const reason = fs.readFileSync(path.join(run, "update-cannot-reason"), "utf8");
    assert.match(reason, /No resident process was running\. /);
    assert.ok(reason.includes(`${item} (OSStatus -25293)`), reason);
    assert.equal(reason.endsWith("\nkeychain-refused\n"), blamed, reason);
  } finally {
    await helper.stop();
  }
});

// A Mac's keeper leaves with the Helper that started it, or stays without one where the switch
// started it. The trial goes on: the next
// Helper's keeper takes it over, and only one that was started and brought none is said to fail.
for (const [what, { helper = "ends", signedIn = 0, tries, bare, mark, back }] of Object.entries({
  "one that was only quit is started again, and its keeper takes the trial over": { helper: "starts", back: false },
  "nobody signed in is waited for": { helper: "starts", signedIn: 20, back: false },
  "one that never starts Kuvo is gone back from": { back: true },
  "one that never starts is gone back from though a keeper runs without it": { bare: true, back: true },
  "Kuvo stopped meanwhile is no verdict": { mark: "paused", back: false },
  "Kuvo turned off meanwhile is no verdict": { mark: "off", back: false },
  "one that keeps ending soon after it starts is gone back from": { helper: "starts", tries: 5, back: true },
})) test(`a Mac's trial whose Kuvo Helper is gone: ${what}`, async t => {
  if (process.platform !== "darwin") return t.skip("Only a Mac's own Kuvo has a Helper.");
  const binary = boxBinary();
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code"), run = path.join(home, "run");
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", "2.2.6");
  const previous = "versions/0.8.0-000000000000/bin", selected = "versions/0.8.1-123456789abc/bin";
  for (const relative of [previous, selected]) {
    write(path.join(home, relative, "kuvo-start"), starter, { mode: 0o700 });
    write(path.join(home, relative, "..", "box.json"), '{"launch":"rust"}');
    fs.symlinkSync(releaseProgram(binary), path.join(home, relative, "kuvo-box"));
    write(path.join(home, relative, "Kuvo Helper.app/Contents/MacOS/Kuvo Helper"),
      "#!/bin/sh\necho '{\"locked\":false,\"refused\":{}}'\n", { mode: 0o700 });
  }
  write(path.join(home, "box/kind"), "mac\n");
  fs.symlinkSync(selected, path.join(home, "bin"));
  const keep = path.join(home, "bin/kuvo-start");
  write(path.join(run, "previous"), previous + "\n");
  const tools = path.join(env.HOME, "tools"), times = path.join(root, "times"), started = path.join(root, "started"), looked = path.join(root, "looked");
  write(path.join(tools, "date"), `#!/bin/sh\necho >>"${times}"; echo $((1000 + $(wc -l <"${times}") * 10))\n`, { mode: 0o700 });
  for (const quiet of ["sleep", "sync"]) write(path.join(tools, quiet), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  // Its Helper, started: the release's name, and with a Helper that starts Kuvo, its keeper's record.
  const next = launch(process.execPath, ["-e", "process.stdin.resume()", keep, "keep"], env, home);
  write(path.join(tools, "launchctl"), `#!/bin/sh
case "$1" in
print)
  [ "$2" = "gui/$(id -u)" ] || exit 0
  echo >>"${looked}"; [ "$(wc -l <"${looked}")" -gt ${signedIn} ] || exit 113 ;;
kickstart)
  readlink "${home}/bin" >>"${started}"
  ${helper === "starts" ? `echo ${next.child.pid} >"${run}/box.pid"` : ":"} ;;
*) exit 1 ;;
esac
`, { mode: 0o700 });
  // The keeper of the Helper before the update: gone as the trial begins, its record left.
  const keeper = launch(process.execPath, ["-e", bare ? "process.stdin.resume()" : "", keep, "keep"], env, home);
  try {
    if (!bare) await keeper.exited;
    write(path.join(run, "box.pid"), String(keeper.child.pid) + "\n");
    if (mark) write(path.join(run, mark), "");
    if (tries) write(path.join(run, "update-trial"), `${selected} ${tries} 1000\n`);
    const theirs = { ...env, KUVO_HOME: home, KUVO_TEST_UNINSTALL_TOOLS: tools, PATH: `${tools}:${env.PATH}` };
    const job = spawnSync(path.join(home, "bin/kuvo-box"), ["helper", "install"], { cwd: home, env: theirs, encoding: "utf8", timeout: 30000 });
    assert.equal(job.status, 0, job.stdout + job.stderr);
    const judged = spawnSync("/bin/sh", [keep, "start-guard", selected, String(keeper.child.pid)], { cwd: home, env: theirs, encoding: "utf8", timeout: 60000 });
    assert.ifError(judged.error);
    assert.equal(judged.status, 0, judged.stdout + judged.stderr);
    const starts = fs.existsSync(started) ? fs.readFileSync(started, "utf8").trim().split("\n") : [];
    assert.equal(fs.readlinkSync(path.join(home, "bin")), back ? previous : selected, judged.stderr);
    assert.equal(fs.existsSync(path.join(run, "previous")), !back, judged.stderr);
    assert.equal(fs.existsSync(path.join(run, "update-cannot")), back, judged.stderr);
    // The release on trial is started once at most, and the one gone back to always.
    assert.deepEqual(starts, [...(mark || tries ? [] : [selected]), ...(back ? [previous] : [])], judged.stderr);
    if (back) assert.match(fs.readFileSync(path.join(run, "update-cannot-reason"), "utf8"), /Kuvo Helper wasn't running/);
  } finally {
    await keeper.stop();
    await next.stop();
  }
});

test("the shell keeper ends a trial whose release to go back to is gone, and keeps one that's only damaged", async t => {
  if (process.platform === "win32") {
    return t.skip("This is the Unix keeper's trial.");
  }
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = fs.readFileSync(fileURLToPath(new URL("../../box/resources/keeper/kuvo-start", import.meta.url)), "utf8")
    .replaceAll("@ENGINE@", "2.2.6");
  const gone = "versions/0.8.0-beta.64-000000000000/bin";
  const damaged = "versions/0.8.0-beta.63-111111111111/bin";
  const selected = "versions/0.8.0-beta.65-123456789abc/bin";
  write(path.join(home, selected, "kuvo-start"), starter, { mode: 0o700 });
  write(path.join(home, selected, "..", "box.json"), '{"launch":"rust"}');
  // (Its folder is there, without its launcher: something may still be got back from it.)
  fs.mkdirSync(path.join(home, damaged), { recursive: true });
  fs.symlinkSync(selected, path.join(home, "bin"));
  const keep = path.join(home, "bin/kuvo-start");
  const keeper = launch(process.execPath, ["-e", "process.stdin.resume()", keep], env, home);
  const guard = () => spawnSync("/bin/sh", [keep, "start-guard", selected, String(keeper.child.pid)], {
    cwd: home, env, encoding: "utf8", timeout: 30000,
  });
  try {
    await until(() => spawnSync("/bin/ps", ["-ww", "-o", "command=", "-p", String(keeper.child.pid)], {
      encoding: "utf8",
    }).stdout?.includes(keep), "the stand-in keeper must own the trial");
    write(path.join(home, "run/box.pid"), String(keeper.child.pid) + "\n");

    // Only damaged: left as it is, for a person or the repair to look at.
    write(path.join(home, "run/previous"), damaged + "\n");
    // (A Mac's trial has this record too. While it's there, backups and restores wait for the update.)
    const trial = path.join(home, "run/update-trial");
    write(trial, `${selected} 1 1000\n`);
    const kept = guard();
    assert.ifError(kept.error);
    assert.equal(kept.status, 0, kept.stdout + kept.stderr);
    assert.equal(fs.readFileSync(path.join(home, "run/previous"), "utf8"), damaged + "\n");
    assert.equal(fs.existsSync(trial), true);

    // Gone: there's nothing to go back to, so the trial ends on the release it's on, and later
    // updates and retiring old releases aren't held by it.
    write(path.join(home, "run/previous"), gone + "\n");
    const ended = guard();
    assert.ifError(ended.error);
    assert.equal(ended.status, 0, ended.stdout + ended.stderr);
    assert.match(ended.stderr, /release to go back to is gone/);
    assert.equal(fs.existsSync(path.join(home, "run/previous")), false);
    assert.equal(fs.existsSync(trial), false);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), selected);
    assert.equal(fs.existsSync(path.join(home, "run/update-cannot")), false);
  } finally {
    await keeper.stop();
  }
});

// macOS keeps all cron starts on a Mac's efficiency cores, and Kuvo's `@reboot` line starts its keeper
// there, before anyone signs in. So the keeper has launchd start it again, outside cron's group.
for (const [what, { group, refuses, moves }] of Object.entries({
  "is started again by launchd": { group: "com.vix.cron", moves: true },
  "stays where launchd won't start it": { group: "com.vix.cron", refuses: true, moves: false },
  "stays where cron didn't start it": { group: "run.kuvo.code.machine", moves: false },
})) test(`a Mac's shell keeper in cron's group: ${what}`, async t => {
  if (process.platform !== "darwin") return t.skip("Only macOS holds back what cron starts.");
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  // (A folder's name can hold what XML can't as it is.)
  env.HOME = path.join(env.HOME, "R&D <home>");
  const home = path.join(env.HOME, ".kuvo-code"), run = path.join(home, "run");
  const selected = "versions/0.8.0-123456789abc/bin", bin = path.join(home, selected);
  for (const file of ["kuvo-start", "kuvo-setsid"]) {
    write(path.join(bin, file), fs.readFileSync(new URL(`../../box/resources/keeper/${file}`, import.meta.url), "utf8")
      .replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  }
  write(path.join(bin, "kuvo-box"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  write(path.join(bin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(selected, path.join(home, "bin"));
  const keep = path.join(home, "bin/kuvo-start");
  const tools = path.join(env.HOME, "tools"), asked = path.join(root, "asked"), moved = path.join(root, "moved");
  // It keeps the Mac awake for as long as the keeper it watches runs.
  const awake = path.join(root, "awake");
  write(path.join(tools, "caffeinate"), `#!/bin/sh\necho "$3" >>"${awake}"\nwhile kill -0 "$3" 2>/dev/null; do sleep 0.1; done\n`, { mode: 0o700 });
  fs.mkdirSync(run, { recursive: true });
  // launchd's stand-in: it runs the job it's given, whose processes are then in a group of its own.
  write(path.join(tools, "run-job.mjs"), `
import { execFileSync, spawn } from "node:child_process";
const job = JSON.parse(execFileSync("/usr/bin/plutil", ["-convert", "json", "-o", "-", process.argv[2]], { encoding: "utf8" }));
if (!job.RunAtLoad || !job.AbandonProcessGroup || job.LimitLoadToSessionType !== "Background") process.exit(5);
spawn(job.ProgramArguments[0], job.ProgramArguments.slice(1), { cwd: job.WorkingDirectory, env: job.EnvironmentVariables, detached: true, stdio: "ignore" }).unref();
`);
  write(path.join(tools, "launchctl"), `#!/bin/sh
echo "$1 $2" >>"${asked}"
case "$1" in
print) if [ -e "${moved}" ]; then echo "name = run.kuvo.code.keeper"; else printf '\t\tname = ${group}\n'; fi ;;
bootstrap) ${refuses ? "exit 5" : `touch "${moved}"; exec "${process.execPath}" "${path.join(tools, "run-job.mjs")}" "$3"`} ;;
esac
`, { mode: 0o700 });
  const recorded = () => { try { return Number(fs.readFileSync(path.join(run, "box.pid"), "utf8")); } catch { return 0; } };
  const alive = pid => spawnSync("/bin/ps", ["-ww", "-o", "command=", "-p", String(pid)], { encoding: "utf8" }).stdout.trim();
  // As after an update: the keeper goes on as the new release's, its caffeinate running already.
  const keeper = launch("/bin/sh", ["-c", 'caffeinate -s -w $$ </dev/null >/dev/null 2>&1 & echo $! >"$1"; exec /bin/sh "$2" keep', "sh", path.join(run, "awake.pid"), keep], { ...env, KUVO_TEST_UNINSTALL_TOOLS: tools, KUVO_TEST_KEEP_ROUND: "1", PATH: `${tools}:${env.PATH}` }, home);
  try {
    if (moves) {
      await until(() => recorded() && recorded() !== keeper.child.pid, "launchd's keeper takes over");
      const next = recorded();
      await until(() => !alive(keeper.child.pid), "cron's keeper leaves");
      assert.equal(alive(next), `sh ${keep} keep`);
    } else {
      await until(() => recorded() === keeper.child.pid, "the keeper goes on where it is");
      assert.equal(alive(keeper.child.pid), `/bin/sh ${keep} keep`);
    }
    // Each keeper has one caffeinate of its own, from its start. (The check it starts comes after that.)
    await until(() => fs.existsSync(path.join(run, "repair.pid")), "the keeper is at its rounds");
    assert.deepEqual(fs.readFileSync(awake, "utf8").trim().split("\n").map(Number),
      [keeper.child.pid, ...(moves ? [recorded()] : [])]);
    const did = fs.readFileSync(asked, "utf8").trim().split("\n").map(line => line.split(" ")[0]);
    assert.equal(did.includes("bootstrap"), group === "com.vix.cron");
    assert.equal(fs.existsSync(path.join(run, "keeper-job.plist")), false);
  } finally {
    const last = recorded();
    await keeper.stop();
    if (last && last !== keeper.child.pid && alive(last).includes(keep)) process.kill(last, "SIGTERM");
    // A keeper's own children outlast it by a moment, and still write in its folder.
    await until(() => !spawnSync("/bin/ps", ["-axww", "-o", "command="], { encoding: "utf8" }).stdout.includes(root), "what the keeper started ends");
  }
});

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
  if (process.platform !== "win32") return t.skip("Uses native Windows status.");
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
    const result = spawnSync(binary.file, command,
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { computer, leases, relay } = await bench(t);
  // The installer accepts the short code shown in Add a Computer and waits for approval.
  const { SetupCodes } = await import("../../relay/src/setup-code.ts");
  const codes = new SetupCodes();
  const server = createServer((request, response) => codes.handle(request, response, "127.0.0.1"));
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const pairing = { KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(server.address().port) };
  const main = await computer("Studio", undefined, () => pairing);
  const ask = main.connect(await main.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json.setup;
  const invite = await ask("POST", "kuvo/computers/add/code", { short: true }, { "x-kuvo-from": "app" });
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
    const relayEnv = { ...pairing, KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, ...wslSession() };
    // (Run beside this test's relay, which answers in this process: never a blocking run.)
    const joining = begin("join", "pipe", relayEnv);
    let said = "";
    joining.child.stdout.setEncoding("utf8").on("data", text => { said += text; });
    joining.child.stdin.end(invite.json.code + "\n");
    const pair = (action, request) => ask("POST", "kuvo/computers/add/pairing",
      { ticket: invite.json.ticket, action, request }, { "x-kuvo-from": "app" });
    await until(() => joining.log().includes("Allow it there") || joining.child.exitCode !== null,
      () => joining.log(), 30_000);
    const pending = await pair("poll");
    assert.equal(pending.json.state, "request", pending.text + joining.log());
    assert.ok(joining.log().includes(pending.json.number));
    const approved = await pair("approve", pending.json.request);
    assert.equal(approved.json.state, "approved", approved.text);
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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

test("a Linux computer whose Kuvo stopped is started again by the installer, and never twice", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
  const { env, home, install, begin, stop } = await freshLinuxInstaller(t, binary);
  const run = name => path.join(home, "run", name);
  const last = ran => JSON.parse(ran.stdout.trim().split("\n").at(-1));
  const status = () => { const ran = install("status"); assert.equal(ran.status, 0, ran.stdout + ran.stderr); return last(ran); };
  const answers = async pid => {
    const reply = await request(readJSON(run("serve.json")), "GET", "kuvo/info");
    assert.equal(reply.status, 200, reply.text);
    if (pid) assert.notEqual(readJSON(run("serve.json")).pid, pid);
  };
  const lives = pid => { try { process.kill(pid, 0); return !/^\d+ \(.*\) Z/.test(fs.readFileSync(`/proc/${pid}/stat`, "utf8")); } catch { return false; } };
  // Every resident of this home, however it was started.
  const residents = () => fs.readdirSync("/proc").filter(pid => {
    try { return /^\d+$/.test(pid) && lives(+pid) && fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").startsWith(path.join(home, "bin/kuvo-box") + "\0serve"); } catch { return false; }
  });
  const kill = async pid => { process.kill(pid, "SIGKILL"); await until(() => !lives(pid), "it should have ended"); };
  // The keeper and the resident both gone, as after a crash: nothing brings them back.
  const crash = async () => {
    const pid = readJSON(run("serve.json")).pid;
    await kill(+fs.readFileSync(run("box.pid"), "utf8"));
    await kill(pid);
    return pid;
  };
  try {
    assert.equal(install("new").status, 0);
    const identity = fs.readFileSync(path.join(home, "machine-id"), "utf8");
    assert.equal(status().verb, null, "one that runs is only attached to");

    let before = await crash();
    let said = status();
    assert.deepEqual([said.verdict, said.verb, said.switching], ["machine", "new", undefined]);
    // Pressed in two windows at once: one starts it, and the other waits or finds it there.
    const children = [begin("new", "pipe"), begin("new", "pipe")];
    const replies = await Promise.all(children.map(async child => {
      let output = "";
      child.child.stdout.setEncoding("utf8");
      child.child.stdout.on("data", text => { output += text; });
      await child.exited;
      return JSON.parse(output.trim().split("\n").at(-1));
    }));
    assert.equal(replies.filter(reply => reply.result === "done" && reply.started).length, 1, JSON.stringify(replies));
    assert.ok(replies.every(reply => ["done", "waits", "nothing"].includes(reply.result)), JSON.stringify(replies));
    await answers(before);
    assert.equal(residents().length, 1);
    assert.equal(status().verb, null);

    // Its keeper is there and only the resident went: the keeper's own start is waited for.
    before = readJSON(run("serve.json")).pid;
    const keeper = fs.readFileSync(run("box.pid"), "utf8");
    await kill(before);
    assert.equal(last(install("new")).result, "done");
    await answers(before);
    assert.equal(fs.readFileSync(run("box.pid"), "utf8"), keeper);
    assert.equal(residents().length, 1);

    // One that can't run says so, and starts once it can.
    before = await crash();
    const starter = path.join(home, "bin/kuvo-start");
    const saved = fs.readFileSync(starter);
    fs.writeFileSync(starter, "#!/bin/sh\nexit 1\n");
    assert.deepEqual(last(install("new")), { result: "failed", verdict: "machine", message: "Part of Kuvo couldn’t be run on this computer." });
    fs.writeFileSync(starter, saved);
    assert.equal(last(install("new")).result, "done");
    await answers(before);
    assert.equal(residents().length, 1);

    // The same computer all along, with nothing set aside.
    assert.equal(fs.readFileSync(path.join(home, "machine-id"), "utf8"), identity);
    assert.equal(fs.existsSync(path.join(home, "trash")), false);
    assert.deepEqual(fs.readdirSync(env.TMPDIR), []);
  } finally {
    stop();
  }
});

test("signed Windows installer makes a fresh computer that starts at sign-in", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  if (process.platform !== "win32") return t.skip("Uses the native Windows installer.");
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
    "bin/kuvo-box.exe": fs.readFileSync(releaseProgram(binary)),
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
    // Its keeper and resident gone, its task turned off: the app's Start Kuvo brings it back.
    const task = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
      `$all = Get-ScheduledTask -TaskPath '\\' | Where-Object { $_.Actions.Execute -eq '${path.join(home, "bin/Kuvo.exe")}' }; if (@($all).Count -ne 1) { exit 3 }; $all | Disable-ScheduledTask | Out-Null; $all | Stop-ScheduledTask`],
      { encoding: "utf8", timeout: 60000 });
    assert.equal(task.status, 0, task.stdout + task.stderr);
    for (const pid of [Number(fs.readFileSync(path.join(home, "run/box.pid"), "utf8")), resident.pid]) {
      try { process.kill(pid); } catch {}
      await until(() => { try { process.kill(pid, 0); return false; } catch { return true; } }, "it should have ended");
    }
    const stopped = answer(install("status"), 0);
    assert.deepEqual([stopped.verdict, stopped.verb], ["machine", "new"]);
    const started = answer(install("new"), 0);
    assert.deepEqual([started.result, started.started], ["done", true]);
    const next = readJSON(path.join(home, "run/serve.json"));
    assert.notEqual(next.pid, resident.pid);
    assert.equal((await request(next, "GET", "kuvo/info")).status, 200);
    assert.equal(answer(install("status"), 0).verb, null);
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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
test("a Linux installer resumes before publishing its staged release", { timeout: 120000 }, t => resumeLinuxInstall(t, "release"));
test("a Linux installer resumes while setting earlier files aside", { timeout: 120000 }, t => resumeLinuxInstall(t, "archive"));

async function resumeLinuxInstall(t, boundary = "startup") {
  const binary = boxBinary();
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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
    // Today's media stage just the release, with no compatibility engine.
    assert.equal(fs.existsSync(engine), false);
    const versions = path.join(home, "versions");
    const versionsInode = fs.statSync(versions).ino;
    if (boundary !== "startup") {
      // Recreate the earlier journal boundary before publishing the release.
      const staging = path.join(home, "updates/install/fresh-machine-media");
      fs.renameSync(versions, path.join(staging, "versions"));
      for (const file of ["bin", "folder-version.json", "machine-id", "run/launch.env"]) {
        fs.unlinkSync(path.join(home, file));
      }
      assert.equal(fs.existsSync(path.join(staging, "engine")), false);
      assert.equal(fs.existsSync(path.join(home, "versions")), false);
      if (boundary === "archive") {
        const marker = path.join(home, "updates/install/fresh-machine.json");
        const attempt = readJSON(marker);
        const aside = path.join(home, "trash", attempt.aside);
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
    assert.equal(fs.statSync(versions).ino, versionsInode);
    assert.equal(fs.existsSync(engine), false);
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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
  if (process.platform !== "linux") return t.skip("Uses the native Linux installer.");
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
  if (process.platform !== "linux" || !cache) {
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
  if (process.platform !== "linux" || !cache || !prior) {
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
  if (process.platform !== "linux" || !cache) {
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
  // An earlier update or add over SSH that never ended left its hold on the account.
  const leftHold = path.join(returned.account, ".kuvo-code-adding");
  fs.symlinkSync("guarded-" + "a".repeat(48), leftHold);
  const longAgo = new Date(Date.now() - 2 * 3600000);
  fs.lutimesSync(leftHold, longAgo, longAgo);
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
  if (process.platform !== "linux" || !cache || programs === undefined) {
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
  if (process.platform !== "darwin") return t.skip("Uses the native Mac installer.");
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
  if (process.platform !== "darwin") return t.skip("Uses the native Mac installer.");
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
    [0, "two", undefined, "This Mac is part of another setup. Unlink it there first (its conversations, projects and bots stay on it), then add it here."],
    [1, "two", "refused", "This Mac is part of another setup. Unlink it there first (its conversations, projects and bots stay on it), then add it here."],
    [1, "two", "refused", "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: both stay as they are."],
  ]);
  assert.equal(fs.readFileSync(path.join(home, "workspace/notes"), "utf8"), "machine's own work");
  assert.equal(fs.readFileSync(path.join(legacy, "Chats/c1/notes.md"), "utf8"), "the earlier app's work");
  assert.deepEqual(fs.readdirSync(home).sort(), ["bin", "box", "engine", "workspace"]);
});

test("an installer over a moved home without programs offers the required download before changing anything", t => {
  const { binary, env, key, release, body } = box(t);
  const home = path.join(env.HOME, ".kuvo-code");
  privateWindowsHome(home);
  const session = path.join(home, "agents/sessions/ses_kept/session.json");
  write(session, '{"id":"ses_kept"}');
  write(path.join(home, "folder-version.json"), '{"version":23}');
  write(path.join(release, "box.tar.gz"), "pack");
  write(path.join(release, "boxes.json"), encode(envelope({
    ...body, kuvo: "box/2", version: "0.8.1", requires: "0.8.0", launch: "rust", packs: { [target]: body.pack },
  }, key)));
  const mac = process.platform === "darwin";
  const windows = process.platform === "win32";
  const bundle = mac && macInstallerBundle(env.HOME, "run.kuvo.code.kept-fixture");
  const asset = mac ? "KuvoCode.dmg" : windows ? `KuvoSetup-${process.arch}.exe` : undefined;
  const link = asset ? `download/v0.8.0/${asset}` : "tag/v0.8.0";
  for (const verb of mac ? ["new"] : ["status", "new"]) {
    const args = mac ? ["install-media", release, ".kuvo-code", bundle, "--start"]
      : [windows ? "install-windows" : "install-linux", verb, release, ".kuvo-code"];
    const run = spawnSync(binary.file, args, {
      cwd: env.HOME, env: { ...env, KUVO_HOME: home, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(run.error);
    const reply = JSON.parse(run.stdout.trim().split("\n").at(-1));
    assert.deepEqual([run.status, reply.result, reply.download?.url],
      [1, "refused", `https://github.com/serhatandic/kuvo/releases/${link}`]);
    assert.equal(fs.readFileSync(session, "utf8"), '{"id":"ses_kept"}');
    assert.equal(fs.existsSync(path.join(home, "trash")), false);
  }
});

// A 0.7 Mac whose newest app was downloaded by hand: that app carries a release after 0.8.0
// (box/2), which never moves an earlier Kuvo Code's sessions (kuvo_keeper::stone). It says so,
// and offers 0.8.0's disk image on its own tag, as the release script publishes it; and leaves the
// earlier app's home and ~/.kuvo-code as they were.
test("the Mac installer of a release after 0.8.0 leaves an earlier app's home to 0.8.0", t => {
  if (process.platform !== "darwin") return t.skip("Uses the native Mac installer.");
  const { binary, env, key, release, body } = box(t);
  const identifier = "run.kuvo.code.stone-fixture";
  const bundle = macInstallerBundle(env.HOME, identifier);
  const home = path.join(env.HOME, ".kuvo-code");
  const legacy = path.join(env.HOME, "Library/Application Support", identifier);
  write(path.join(legacy, "Chats/c1/notes.md"), "the earlier app's work");
  write(path.join(legacy, "opencode/data/session.json"), "{}");
  write(path.join(release, "box.tar.gz"), "pack");
  write(path.join(release, "boxes.json"), encode(envelope({
    ...body, kuvo: "box/2", version: "0.8.1", requires: "0.8.0", launch: "rust", packs: { [target]: body.pack },
  }, key)));
  const entry = path.join(release, "kuvo-install");
  fs.copyFileSync(new URL("../../box/resources/install/kuvo-install", import.meta.url), entry);
  fs.copyFileSync(binary.file, path.join(release, "kuvo-install-bin"));
  const inventory = folder => fs.readdirSync(folder, { recursive: true }).sort().map(relative => {
    const file = path.join(folder, relative);
    return [relative, fs.statSync(file).isDirectory() ? null : digest(fs.readFileSync(file))];
  });
  const before = inventory(legacy);
  const replies = ["status", "move", "new"].map(verb => {
    const run = spawnSync("/bin/sh", [entry, verb, "--app", bundle], {
      cwd: env.HOME, env: { ...env, KUVO_TEST_RELEASE_KEY: key.key }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(run.error);
    const { verdict, verb: offered, message, result, download } = JSON.parse(run.stdout.trim().split("\n").at(-1));
    return [run.status, verdict, offered ?? result, message, download];
  });
  assert.deepEqual(replies, [
    [0, "app-07", "move", undefined, undefined],
    [1, "app-07", "refused", "This Mac has an earlier Kuvo Code: it moves to Kuvo 0.8.0 first, then updates to this version.",
      { label: "Download Kuvo 0.8.0", url: "https://github.com/serhatandic/kuvo/releases/download/v0.8.0/KuvoCode.dmg" }],
    [1, "app-07", "refused", "Kuvo Code has your sessions and settings on this Mac already: they move into their new place instead.", undefined],
  ]);
  // (That's where scripts/release.sh publishes a release's disk image, and its appcast names it.)
  const script = fs.readFileSync(new URL("../../scripts/release.sh", import.meta.url), "utf8");
  assert.match(script, /^GITHUB=https:\/\/github\.com\/serhatandic\/kuvo\/releases$/m);
  assert.match(script, /"\$ADDRESS\/download\/v\$VERSION\/KuvoCode\.dmg"/);
  assert.deepEqual(inventory(legacy), before, "the earlier app's home is as it was");
  assert.equal(fs.existsSync(home), false, "nothing of the newer release's is made");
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
  const args = verb === "status" ? install : ["install-media", release, ".kuvo-code", bundle, ...(verb === "new" ? ["--start"] : [])];
  const run = spawnSync(binary.file, args, {
    cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
  });
  assert.ifError(run.error);
  return [run.status, JSON.parse(run.stdout)];
}

test("installer refuses future or unreadable making markers before acting", t => {
  const fixture = box(t);
  const { env, binary, release } = fixture;
  const home = path.join(env.HOME, ".kuvo-code");
  privateWindowsHome(home);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.making-fixture") : undefined;
  const ask = verb => {
    if (bundle && verb !== "media-status") return macInstallerRequest(fixture, bundle, verb);
    const install = ["install", `--${verb}`, "--root", ".kuvo-code"];
    const args = verb === "media-status" ? ["install", "--status", "--root", ".kuvo-code", "--media", release, ...(bundle ? ["--app", bundle] : [])]
      : verb === "status" ? install : ["install-linux", verb === "shell-status" ? "status" : verb, release, ".kuvo-code"];
    const result = spawnSync(binary.file, args, {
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
  verbs.push("media-status", ...(process.platform === "linux" ? ["shell-status"] : []));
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
  privateWindowsHome(home);
  const bundle = process.platform === "darwin" ? macInstallerBundle(env.HOME, "run.kuvo.code.receipt-fixture") : undefined;
  const ask = verb => {
    if (bundle && verb !== "media-status") return macInstallerRequest(fixture, bundle, verb);
    const args = verb === "media-status" ? ["install", "--status", "--root", ".kuvo-code", "--media", release, ...(bundle ? ["--app", bundle] : [])]
      : verb === "status" ? ["install", "--status", "--root", ".kuvo-code"] : ["install-linux", verb === "shell-status" ? "status" : verb, release, ".kuvo-code"];
    const result = spawnSync(binary.file, args, { cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000 });
    assert.ifError(result.error);
    assert.ok(result.stdout, result.stderr);
    return [result.status, JSON.parse(result.stdout)];
  };
  const primary = path.join(home, "bin/.installed.json"), legacy = path.join(home, "updates/installed.json");
  const verbs = process.platform === "win32" ? ["status"] : ["status", "new", "move"];
  verbs.push("media-status", ...(process.platform === "linux" ? ["shell-status"] : []));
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
  const selected = "versions/0.8.0-111111111111/bin";
  write(path.join(home, "active-release"), selected);
  write(path.join(home, selected, ".installed.json"), '{"formatVersion":2}');
  assert.deepEqual(ask("status"), [1, { result: "refused", message: "Installed Box receipt format version 2 is unsupported (this build writes 1)." }]);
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
    const args = verb === "status" ? install : ["install-linux", verb, release, ".kuvo-code"];
    const result = spawnSync(binary.file, args, {
      cwd: env.HOME, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
    });
    assert.ifError(result.error);
    assert.ok(result.stdout, result.stderr);
    return [result.status, JSON.parse(result.stdout)];
  };
  const setup = "set_" + Buffer.alloc(16, 15).toString("base64url"), operation = Buffer.alloc(16, 91).toString("base64url");
  const receipts = path.join(env.HOME, ".kuvo-code-removal-receipts");
  const marker = path.join(receipts, "last-setup-wipe"), detached = path.join(receipts, `erase-${operation}`);
  privateWindowsHome(receipts); privateWindowsHome(home);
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
  // A released move worker's actual entrypoint and arguments, not just the word
  // "rehome" somewhere in an unrelated process's command line.
  const worker = path.join(env.HOME, "kuvo-link.js");
  write(worker, "console.log('ready');process.stdin.resume()");
  const holder = launch(process.execPath, [worker, "rehome", home], env, env.HOME, "pipe");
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

// An app's signed legacy repair runs the stored bridge's own installer on
// the released app home. Only the OS launcher and the public feed/key are
// substituted in this disposable account; the bridge and candidate run as shipped.
for (const tag of ["v0.7.2", "v0.8.0-beta.1"]) {
  test(`${tag} repairs to the stored bridge and then updates unattended to Rust`, { timeout: 420000 }, async t => {
    const binary = boxBinary(), bridgeFolder = process.env.KUVO_CONFORMANCE_BRIDGE;
    const engineProgram = process.env.KUVO_CONFORMANCE_OPENCODE;
    if (process.platform !== "darwin" || !bridgeFolder || !engineProgram)
      return t.skip("Supply the stored signed bridge and its pinned OpenCode executable on a Mac.");
    const bridge = releasedPack(bridgeFolder);
    assert.equal(bridge.manifest.version, "0.8.0-beta.49");
    const { generateRelease } = await import("./compat/generate.mjs");
    const root = fs.realpathSync(scratch()), fixture = path.join(root, "legacy");
    t.after(() => fs.rmSync(root, { recursive: true, force: true }));
    await generateRelease(tag, fixture);
    const app = readJSON(path.join(fixture, "app-world.json"));
    const home = app.K, run = path.join(home, "run");
    // This rehearsal concerns data/identity and the updater, not Keychain
    // access. The released app fixture has no native key handover tool here.
    fs.rmSync(path.join(app.bundle, "Contents/MacOS/kuvo-keys"));
    const original = fs.readFileSync(path.join(app.S, "Chats/c1/notes.md"), "utf8");
    const originalLink = fs.readFileSync(path.join(app.S, "phone-link.json"));
    // What was chosen in that app's Settings.
    const preferences = path.join(app.home, "Library/Preferences", path.basename(app.S) + ".plist");
    if (!fs.existsSync(preferences)) {
      fs.mkdirSync(path.dirname(preferences), { recursive: true });
      assert.equal(spawnSync("/usr/bin/plutil", ["-create", "binary1", preferences], { timeout: 10000 }).status, 0);
    }
    for (const [name, kind, value] of [["keepsAwake", "-bool", "NO"], ["toolApproval", "-string", "askFirst"]]) {
      const changed = ["-replace", "-insert"].some(verb => spawnSync("/usr/bin/plutil", [verb, name, kind, value, preferences], { timeout: 10000 }).status === 0);
      assert.ok(changed, name + " couldn't be chosen");
    }
    const media = path.join(root, "bridge-media");
    fs.mkdirSync(media);
    fs.copyFileSync(bridge.archive, path.join(media, path.basename(bridge.archive)));
    fs.copyFileSync(path.join(bridgeFolder, "boxes.json"), path.join(media, "boxes.json"));
    // (The installer that release shipped with: today's takes only Rust releases.)
    fs.copyFileSync(new URL("./compat/fixtures/bridge-kuvo-install", import.meta.url), path.join(media, "kuvo-install"));
    const key = keypair(), runtime = typescriptRuntime(), pin = bridge.manifest.engine;
    const candidateTree = path.join(root, "native-pack"), version = "0.8.0";
    const built = spawnSync(process.execPath, [fileURLToPath(new URL("../../scripts/rust-box-files.mjs", import.meta.url)),
      fileURLToPath(new URL("../../", import.meta.url)), version, candidateTree, "unix", releaseProgram(binary)],
      { encoding: "utf8", timeout: 30000 });
    assert.equal(built.status, 0, built.stderr);
    assert.equal(fs.existsSync(path.join(candidateTree, "bin/kuvo-keeper")),
      fs.existsSync(path.join(path.dirname(binary.file), "kuvo-keeper")), "the pack carries the keeper that was built");
    const archive = path.join(root, "native.tar");
    assert.equal(spawnSync("tar", ["cf", archive, "-C", candidateTree, "box.json", "bin", "config"], { timeout: 30000 }).status, 0);
    const native = gzipSync(fs.readFileSync(archive), { level: 1 }), hash = digest(native);
    let publish = false, checks = 0, signed;
    const pending = [];
    const feed = createServer((req, res) => {
      if (req.url === "/boxes.json") {
        checks++;
        if (!publish) { pending.push(res); return; }
        return res.end(signed);
      }
      if (req.url === "/native.tar.gz") return res.end(native);
      if (req.url === "/bridge.tar.gz") return res.end(fs.readFileSync(bridge.archive));
      res.writeHead(404).end();
    });
    feed.listen(0, "127.0.0.1"); await once(feed, "listening");
    t.after(() => { feed.closeAllConnections(); feed.close(); });
    const base = "http://127.0.0.1:" + feed.address().port;
    const descriptor = { url: base + "/native.tar.gz", sha256: hash, size: native.length };
    const embedded = signEnvelope({ ...bridge.manifest,
      pack: { ...bridge.manifest.pack, url: base + "/bridge.tar.gz" } }, key);
    signed = encode(signEnvelope({ kuvo: "box/1", engine: bridge.manifest.engine,
      darwin: bridge.manifest.darwin, linux: bridge.manifest.linux, version, launch: "rust", spreads: true, pack: descriptor,
      packs: { [target]: descriptor }, bridge: encode(embedded), released: "2020-01-01T00:00:00Z",
      switchAt: new Date(0).toISOString() }, key));
    // The released automatic check predates the test-feed seam. The existing
    // predecessor conformance harness substitutes its public trust anchor in
    // a runtime preload without rewriting the released bundle. Also route
    // its fixed public feed to this local test feed.
    const preload = path.join(root, "fixture-feed.mjs");
    write(preload, `import { Buffer } from "node:buffer";
const from = Buffer.from;
Buffer.from = function(value, encoding, ...args) {
  return from.call(this, value === "iLSFoygG8wg+r2yj+/qnoMHpZIhPKRNLlf9vpEKmx0A=" && encoding === "base64" ? process.env.KUVO_TEST_RELEASE_KEY : value, encoding, ...args);
};
const actual = globalThis.fetch;
globalThis.fetch = function(input, options) {
  const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
  if (url.endsWith("/releases/latest/download/boxes.json") || url.endsWith("/releases/latest/download/boxes-beta.json")) return actual(process.env.KUVO_TEST_RELEASE_FEED, options);
  if (new URL(url).hostname === "127.0.0.1") return actual(input, options);
  return Promise.reject(new Error("Offline rehearsal"));
};`);
    const quote = word => "'" + word.replaceAll("'", "'\\''") + "'";
    const stagedEngine = path.join(app.engine, pin, "opencode");
    fs.copyFileSync(engineProgram, stagedEngine);
    fs.chmodSync(stagedEngine, 0o700);
    const tools = path.join(root, "os-tools"), registration = path.join(tools, "registered");
    write(path.join(tools, "launchctl"), `#!/bin/sh
case "$1" in
 print|kickstart) [ -f ${quote(registration)} ];;
 bootstrap) touch ${quote(registration)};;
 *) exit 1;;
esac
`, { mode: 0o700 });
    for (const name of ["open", "security", "crontab", "caffeinate"]) write(path.join(tools, name), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
    const env = { ...isolatedEnv(root), HOME: app.home, TMPDIR: path.join(app.home, "tmp"),
      PATH: tools + ":/usr/bin:/bin:/usr/sbin:/sbin", KUVO_TEST_UNINSTALL_TOOLS: tools,
      BUN_OPTIONS: "--preload=" + preload, KUVO_TEST_REHOME_KEYCHAIN: path.join(root, "no-keychain"), KUVO_TEST_RELEASE_KEY: key.key,
      KUVO_TEST_RELEASE_FEED: base + "/boxes.json", KUVO_TEST_KEEP_ROUND: "1", KUVO_TEST_PATH_ONLY: "1",
      KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_RELAY: "ws://127.0.0.1:1", KUVO_RELAY_URL: "ws://127.0.0.1:1" };
    const agents = agentsOn(home, env);
    Object.assign(env, agents.env, { PATH: tools + ":" + agents.env.PATH, KUVO_SANDBOX: "off" });
    const began = performance.now();
    const installer = launch("/bin/sh", [path.join(media, "kuvo-install"), "move", "--app", app.bundle], env, app.home, "pipe");
    let output = "";
    installer.child.stdout.on("data", chunk => { output += chunk; });
    try {
      assert.equal((await installer.exited).code, 0, output + installer.log());
      assert.equal(JSON.parse(output.trim().split("\n").at(-1)).result, "done", output);
      assert.equal(fs.readFileSync(path.join(home, "bin/box-version"), "utf8").trim(), bridge.manifest.version);
      assert.equal(digest(fs.readFileSync(path.join(home, "bin/kuvo-link.js"))), digest(fs.readFileSync(releasedFixture("kuvo-link.js"))));
      t.diagnostic(tag + " authenticated repair installed the released bridge in " + Math.round(performance.now() - began) + " ms");
    } finally { await installer.stop(); }

    // The OS's launcher is stood in, not the release updater. It starts the
    // installed keeper and replaces its foreground service whenever the
    // keeper selects another release, with no user/app update request.
    const shell = path.join(home, "bin/kuvo-start");
    const judge = launch("/bin/sh", [shell, "keep"], { ...env, KUVO_HOME: home }, home);
    let running, restarting, restartError, stopped = false, agentBridge, settings;
    const startService = () => {
      if (stopped) return;
      const child = running = launch("/bin/sh", [shell, "serve"], { ...env, KUVO_HOME: home }, home);
      child.child.stdin.write(encode({ password: "test-helper", renews: true }) + "\n");
      restarting = child.exited.then(async () => {
        if (stopped || !publish) return;
        await until(() => stopped || fs.readFileSync(path.join(home, "bin/box-version"), "utf8").trim() === version,
          "the keeper selects the new release before the Helper restarts it", 120000);
        if (!stopped) startService();
      }).catch(error => { restartError ??= error; });
    };
    const log = () => judge.log() + ["serve.log", "update.json", "fleet-cannot.json", "fleet-ready.json", "update-start.log", "update-cannot-reason"]
      .map(name => { const file = path.join(run, name); return fs.existsSync(file) ? "\n" + name + ": " + fs.readFileSync(file, "utf8").slice(-5000) : ""; }).join("");
    const healthy = wanted => until(async () => {
      try {
        if (fs.readFileSync(path.join(home, "bin/box-version"), "utf8").trim() !== wanted) return false;
        const record = readJSON(path.join(run, "serve.json"));
        return (await request(record, "GET", "kuvo/info", undefined, {}, 1500)).status === 200 && record;
      } catch { return false; }
    }, log, 120000);
    try {
      startService();
      const old = await healthy(bridge.manifest.version);
      const oldSetup = (await request(old, "GET", "kuvo/setup")).json;
      const added = await request(old, "POST", "kuvo/work-queue/items", { title: "Repaired work", operation: "repaired-work" }, headers);
      assert.equal(added.status, 200, added.text);
      const item = added.json.item.id;
      const bot = "bot_bridge_rehearsal";
      write(path.join(home, "bots", bot, "bot.json"), encode({ kuvo: 1, id: bot, name: "Bridge rehearsal bot" }));
      write(path.join(home, "bots", bot, "session"), "ses_bridge_rehearsal");
      seedSession(home, "ses_bridge_rehearsal");
      // What a subscription's own log says was used: the bridge keeps it in its own Insights index,
      // and this release makes a new one from the same log.
      const provider = "claude-code@rehearsal", model = { providerID: provider, id: "claude-opus-4-6" }, spent = Date.now() - 5000;
      const accounts = path.join(home, "agents/accounts.json"), usageSession = path.join(home, "agents/sessions/ses_bridge_usage");
      write(accounts, encode([...(fs.existsSync(accounts) ? readJSON(accounts) : [{ formatVersion: 1 }]), { kind: "claude", id: "rehearsal", label: "Rehearsal" }]));
      write(path.join(usageSession, "session.json"), encode({ id: "ses_bridge_usage", title: "Used on the bridge", model, agent: "build",
        projectID: "fixture", time: { created: spent - 1000, updated: spent + 1000 }, location: { directory: home } }));
      write(path.join(usageSession, "agent.json"), encode({ threads: { [provider]: { state: { claudeSession: "bridge-thread" } } } }));
      write(path.join(usageSession, "messages.json"), encode([{ id: "step_usage", type: "assistant", time: { created: spent - 1000, completed: spent + 1000 },
        model, agent: "build", tokens: { input: 200, output: 10, cache: { read: 0, write: 0 } }, content: [] }]));
      write(path.join(home, "agents/claude/accounts/rehearsal/projects/project/bridge.jsonl"), JSON.stringify({ timestamp: new Date(spent).toISOString(),
        sessionId: "bridge-thread", requestId: "req-bridge", message: { id: "bridge-call", model: model.id, usage: { input_tokens: 100, output_tokens: 10, cache_read_input_tokens: 20 } } }) + "\n");
      const used = async record => {
        let answer;
        assert.equal((await request(record, "POST", "kuvo/agents/api/kuvo/insights/refresh", {}, headers)).status, 202);
        const calls = async () => (answer = await request(record, "GET", "kuvo/agents/api/kuvo/insights/sessions?period=7&zone=UTC", undefined, headers))
          .json?.data?.sessions?.find(row => row.session === "ses_bridge_usage")?.processed === 130;
        return until(calls, () => "Insights doesn't show what the log says: " + answer?.status + " " + answer?.text?.slice(0, 3000) + "\n" + log(), 30000);
      };
      const chosenThere = async record => {
        const [work, approval] = [(await request(record, "GET", "kuvo/work/settings", undefined, headers)).json, (await request(record, "GET", "kuvo/approval", undefined, headers)).json];
        return [work?.keepsAwake, approval?.default, approval?.fullAccess];
      };
      assert.deepEqual(await chosenThere(old), [false, "askFirst", false]);
      const runningSession = "ses_bridge_turn", pausedSession = "ses_bridge_waits";
      // (The bridge's installer made the agents' folder anew, so its sign-in is given again.)
      agents.signIn();
      agents.seed(runningSession, { directory: home, title: "Working through repair" });
      agents.seed(pausedSession, { directory: home, title: "Paused through repair" });
      settings = await settingsEngine(home);
      agentBridge = await startClaudeBridge(boxBinary(releasedFixture("kuvo-link.js")), home, env, { engine: settings });
      // As when kuvo-start starts the companion itself, expose its actual
      // process ID to the release keeper's bridge-stop machinery.
      write(path.join(run, "agents.pid"), String(agentBridge.child.pid) + "\n");
      await used(old);
      assert.ok(fs.existsSync(path.join(home, "agents/usage/insights.sqlite")), "the bridge keeps Insights in its own index");
      await agents.holdTurn(runningSession);
      const oldRows = await agents.rows(old, runningSession);
      const token = oldRows.filter(row => row.type === "user").at(-1).text;
      const oldHolders = holderRecords(home).map(({ id, pid, child }) => ({ id, pid, child }));
      assert.ok(oldHolders.length, "the installed bridge holds an actual running turn");
      // A message that waits in a paused conversation, with a file.
      const waits = { id: "msg_bridge_waits", text: "Waits through the update", files: [{ name: "note.txt", uri: "data:text/plain;base64,aGVsbG8=" }] };
      const waiting = async record => (await request(record, "GET", `kuvo/sessions/${pausedSession}/queue`, undefined, headers)).json;
      const stop = await request(old, "POST", `kuvo/sessions/${pausedSession}/stop`, {}, headers);
      assert.equal(stop.status, 200, stop.text);
      const sent = await request(old, "POST", `kuvo/sessions/${pausedSession}/send`, { ...waits, words: waits.text, delivery: "queue" }, headers);
      assert.equal(sent.status, 200, sent.text);
      const waitedThere = await waiting(old);
      assert.deepEqual([waitedThere.paused, waitedThere.waiting?.map(row => [row.id, row.text])], [true, [[waits.id, waits.text]]], JSON.stringify(waitedThere));
      assert.ok(fs.existsSync(path.join(run, "queues.json")) && fs.existsSync(path.join(run, "waiting", waits.id + ".json")), "the bridge keeps its queue in files");
      const queueFile = path.join(run, "work-queue/queues/usr_you.json"), keptQueue = fs.readFileSync(queueFile, "utf8");
      assert.ok(keptQueue.includes("Repaired work"));
      const switching = performance.now();
      publish = true; for (const res of pending) res.end(signed);
      const current = await healthy(version);
      await until(() => !fs.existsSync(path.join(run, "previous")), log, keeperTrialMs);
      assert.notEqual(current.pid, old.pid);
      // Neither public version has a Work Queue, so what the bridge kept in files isn't read: the
      // queue opens as a new one, and the files stay as they were.
      await queueReady((method, route) => request(current, method, route));
      assert.equal((await request(current, "GET", "kuvo/work-queue/items/" + item)).status, 404);
      assert.equal(fs.readFileSync(queueFile, "utf8"), keptQueue);
      assert.deepEqual(await chosenThere(current), [false, "askFirst", false]);
      const waitsHere = await waiting(current);
      assert.deepEqual([waitsHere.paused, waitsHere.waiting?.map(row => [row.id, row.text])], [true, [[waits.id, waits.text]]], JSON.stringify(waitsHere));
      assert.ok(!agents.prompts().some(text => text.includes(waits.text)), "a message of a paused conversation went by itself");
      await until(() => !fs.existsSync(path.join(run, "queues.json")) && !fs.existsSync(path.join(run, "waiting")),
        "the files the bridge kept its queue in are still there", 30000);
      const resumed = await request(current, "POST", `kuvo/sessions/${pausedSession}/queue/resume`, {}, headers);
      assert.equal(resumed.status, 200, resumed.text);
      await until(() => agents.prompts().some(text => text.includes(waits.text)), () => "the message that waited never went\n" + log(), 30000);
      const newSetup = (await request(current, "GET", "kuvo/setup")).json;
      assert.equal(newSetup.you?.key, oldSetup.you?.key);
      assert.equal(newSetup.setup, oldSetup.setup);
      await used(current);
      assert.equal(readJSON(path.join(home, "bots", bot, "bot.json")).name, "Bridge rehearsal bot");
      assert.equal(readJSON(path.join(home, "agents/sessions/ses_bridge_rehearsal/session.json")).id, "ses_bridge_rehearsal");
      assert.equal(fs.readFileSync(path.join(app.S, "Chats/c1/notes.md"), "utf8"), original);
      assert.deepEqual(fs.readFileSync(path.join(app.S, "phone-link.json")), originalLink);
      const rows = await until(async () => {
        const read = await agents.rows(current, runningSession);
        return read.some(row => row.type === "user" && row.text?.includes(token)) && read;
      }, "the running bridge conversation must still read", 20000);
      assert.ok(rows.some(row => row.type === "assistant" && row.content?.some(block => block.text === "Working.")));
      // The one TypeScript-to-Rust handover intentionally ends old-protocol
      // holders; a Rust holder can only be taken over from a Rust resident.
      const gone = pid => {
        if (!pid) return true;
        const seen = spawnSync("/bin/ps", ["-p", String(pid), "-o", "stat="], { encoding: "utf8" });
        return seen.status === 1 || (seen.status === 0 && /^Z/.test(seen.stdout.trim()));
      };
      await until(() => {
        const outstanding = holderRecords(home).filter(row => oldHolders.some(old => old.id === row.id && old.pid === row.pid));
        // A released holder can leave its terminal record after exiting.
        // Only after its exact process is gone can the new resident safely
        // ignore it; its final journal must not be thrown away.
        return oldHolders.every(old => gone(old.pid) && gone(old.child)) && outstanding.every(row => row.exited?.heardAll === true);
      }, () => "the old holder was not settled at the protocol boundary: " + JSON.stringify(holderRecords(home)) + "\n" + log(), 20000);
      assert.ok(checks > 0, "the release check must have come from the installed keeper");
      t.diagnostic(tag + " bridge switched unattended and confirmed in " + Math.round(performance.now() - switching) + " ms");
    } finally {
      stopped = true;
      write(path.join(run, "off"), "");
      const cleanup = await Promise.allSettled([running?.stop(), restarting, judge.stop(), agentBridge?.stop()]);
      cleanup.push(...await Promise.allSettled([stopFixtureHolders(home), settings?.close()]));
      if (restartError) throw restartError;
      const failed = cleanup.find(result => result.status === "rejected");
      if (failed) throw failed.reason;
    }
  });
}

test("kuvo-install creates a new Mac home and moves the released homes", { timeout: 420000 }, async t => {
  const binary = boxBinary();
  if (process.platform !== "darwin") {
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
    write(path.join(tree, "bin/kuvo-box"), fs.readFileSync(releaseProgram(binary)), { mode: 0o700 });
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

// The stored bridge (a TypeScript release older computers update through) stages the signed Rust pack.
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

// (It starts 25 agents' turns one after another, over a second each: its time is for those.)
test("the Helper menu counts local turns, asks and background work and follows changes", { timeout: 120000 }, async t => {
  // (On the Rust box the conversations are the coding agents', on the scripted Antigravity: their turns
  // held, the ask one of its own.)
  const { computer } = await bench(t, { agents: true });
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
  saveItems(path.join(here.home, "run/work-queue"), "usr_you", [
    { id: "wqi_" + "a".repeat(20), title: "Needs you", status: "needs-you" },
  ]);
  for (const each of [...work, asking, finished, archived, sub, lead]) {
    here.agents.seed(each.id, { title: each.title, directory: each.location.directory, created: each.time.created,
      updated: each.time.updated, parent: each.parentID, metadata: each.metadata, ...(each === asking && { permissions: askFirst }) });
  }
  const resident = await here.start().ready();
  const read = async () => {
    const reply = await request(resident, "GET", "kuvo/box/at-work");
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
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
  // (The scripted Antigravity's account has its plan's rings.)
  assert.deepEqual(initial.rings.filter(ring => ring.service !== "antigravity"), []);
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
    await here.agents.finishTurn(work[1].id);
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
  // (On the Rust box the conversations are the coding agents', on the scripted Antigravity.)
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const here = await computer("Helper peer facts");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  let peer = await releaseMailPeer(t, relay, main, 2);
  await releaseMailPeer(t, relay, main, 3);
  const local = sessionOf({ id: "ses_local", title: "Local work", directory: here.home });
  const bot = "bot_menu", folder = path.join(here.home, "bots", bot);
  const lead = sessionOf({ id: "ses_menulead", directory: folder });
  for (const each of [local, lead]) here.agents.seed(each.id, { title: each.title, directory: each.location.directory });
  write(path.join(folder, "bot.json"), encode({ kuvo: 1, id: bot, name: "Menu bot" }));
  write(path.join(folder, "session"), lead.id);
  const resident = await here.start().ready();
  await here.agents.holdTurn(local.id);
  await peer.ready();
  const menu = async () => {
    const answer = await queueReady((method, route) => request(resident, method, route), "kuvo/box/at-work");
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
  const since = Date.now() - 3.5 * 3600000;
  peer.announce({ working: 2, atWork: [{ id: "ses_one", title: "Ship\n release", since }, { id: "bad id" }], waiting: 12,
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
  assert.equal(announced.atWork[0].id, local.id);
  assert.equal(announced.atWork[0].title, "Local work");
  assert.equal(announced.atWork[0].agent, "Antigravity");
  assert.ok(Number.isFinite(announced.atWork[0].since));
  assert.deepEqual(announced.asking, []);
  peer.leave();
  const away = await until(async () => (await read()).find(row => row.key === member.key && row.reach === "away"), "the peer should be found away");
  assert.equal(away.working, undefined);
  assert.equal(away.waiting, undefined);
  assert.deepEqual(away.sessions, []);
  assert.deepEqual(away.asking, []);
  const {computers, row} = await until(async () => {
    const computers = (await request(resident, "GET", "kuvo/computers")).json;
    const row = computers.computers.find(row => row.key === member.key);
    return row?.reach === "away" && {computers, row};
  }, "the Computers list must hear the relay departure");
  assert.ok(Number.isFinite(row.lastSeen));
  assert.deepEqual([row.lastSeenWords, row.lastSeenShort], ["just now", "now"]);
  assert.deepEqual([row.atWork[0].since, row.atWork[0].sinceWords, row.atWork[0].sinceShort], [since, "3h ago", "3h"]);
  assert.equal(row.atWork[0].id, "ses_one");
  assert.equal(row.atWork[0].waiting, true);
  assert.ok(computers.setupUpdate.away.some(row => row.key === member.key));
  write(path.join(here.home, "run/reach-again.json"), JSON.stringify({ [member.key]: Date.now() }));
  const connecting = await until(async () => (await read()).find(row => row.key === member.key && row.reach === "connecting"), "the active Connect request should be visible");
  assert.equal(connecting.working, undefined);
  peer = await releaseMailPeer(t, relay, main, 2);
  peer.announce({ working: 1, atWork: [{ id: "ses_back" }], waiting: 0, asking: [] });
  const back = await until(async () => (await read()).find(row => row.key === member.key && row.working === 1 && row.reach === "connected"), "the returning peer should be heard");
  assert.deepEqual(back.sessions, [{ id: "ses_back" }]);
  assert.equal(back.waiting, 0);
  assert.deepEqual(back.asking, []);
});

test("the Helper menu projects account rings and follows readings and sign-out", { timeout: 60000 }, async t => {
  if (process.env.KUVO_CONFORMANCE_AGENT_FIXTURE !== "1") {
    return t.skip("Use the agent-runtime-fixture build for the plan-limit source stand-in.");
  }
  const { computer, relay } = await bench(t);
  const here = await computer("Helper account rings");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const claude = { service: "claude", title: "Claude", boxes: [{ here: true }, { key: member.key }, { key: member.key }] };
  const other = { service: "codex", title: "Codex · Work", boxes: [{ key: main.key }], rings: { short: { used: 1.4, level: "over" }, long: { used: "bad", level: "calm" } } };
  let rows = [claude, other, { service: "ended", title: "Ended", ended: true }, { service: "invalid" },
    { service: "gemini", title: "Gemini", boxes: [], rings: { short: { used: -0.2, level: "calm" } } }];
  const publish = next => {
    rows = next;
    write(path.join(here.home, "run/plan-limit-rows-fixture.json"), encode(rows));
  };
  publish(rows);
  const resident = await here.start().ready();
  const menu = async () => {
    const answer = await queueReady((method, route) => request(resident, method, route), "kuvo/box/at-work");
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
    const answer = await queueReady((method, route) => request(resident, method, route), "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual([answer.json.applies, answer.json.working, answer.json.background, answer.json.busy], [true, 0, 0, false]);
    assert.equal(answer.json.computers[0].kind, "mac");
    assert.equal(answer.json.computers[0].name, "Menu Mac");
    const info = await request(resident, "GET", "kuvo/info");
    assert.ok(info.json.features.includes("box.atWork"));
  } finally { await child.stop(); }
});


test("the Helper menu counts a known session's background work, without calling the session at work", { timeout: 45000 }, async t => {
  // (On the Rust box the conversation is a coding agent's, on the scripted Antigravity.)
  const { computer } = await bench(t, { agents: true });
  const here = await computer("Helper retained background");
  const bot = "bot_background", folder = path.join(here.home, "bots", bot);
  const session = sessionOf({ id: "ses_background", title: "Background task", directory: folder });
  here.agents.seed(session.id, { title: session.title, directory: folder });
  write(path.join(folder, "bot.json"), encode({ kuvo: 1, id: bot, name: "Background bot" }));
  write(path.join(folder, "session"), session.id);
  const file = path.join(here.home, "run/work/background.json");
  const task = id => ({ tasks: [{ id, since: Date.now() }] });
  await menuBackground(file, { [session.id]: task("task_local"), ses_orphan: task("task_orphan") });
  const resident = await here.start().ready();
  const read = async () => {
    const answer = await queueReady((method, route) => request(resident, method, route), "kuvo/box/at-work");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  // (A command left running isn't a turn, so its session isn't at work: the menu counts its work
  // with the unknown session's as background, and the computer as busy, so quitting or updating
  // says so.)
  const facts = await until(async () => { const facts = await read(); return facts.background === 2 && facts; }, "the known session's background work to be counted");
  assert.equal(facts.working, 0);
  assert.deepEqual(facts.sessions, []);
  assert.equal(facts.busy, true);
  const list = await request(resident, "GET", "kuvo/sessions/list");
  assert.equal(list.json.sessions[session.id].running, true);
  const events = await openLine(resident, "", "kuvo/box/at-work/events", {}, 20_000);
  try {
    const frames = events.frames();
    const first = (await frames.next()).value;
    assert.deepEqual([first.working, first.background, first.busy], [0, 2, true]);
    await menuBackground(file, {});
    // The engine's next session event observes the new background inventory too (the Rust box
    // follows the inventory itself).
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.busy);
    assert.equal(changed.value.working, 0);
    assert.equal(changed.value.background, 0);
  } finally { events.close(); }
});
