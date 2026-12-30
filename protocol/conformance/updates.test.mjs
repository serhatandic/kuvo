// The update command admits only signed manifests and checks the selected pack before staging.
// Each scenario uses freshly generated test signing keys and isolated local packs.
import { saveRunning } from "./running-work.mjs";
import { doneRow } from "./done-store.mjs";
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { queueReady, boxBinary, boxCommand, helperFixtureKeeper, isolatedEnv, launch, openLine, readJSON, request, scratch, startBox, staysAt, typescriptRuntime, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { announcedBy, mailBetween } from "./paired.mjs";
import { bench } from "./bench.mjs";
import { boxPack, fixtureProcess } from "./installed-app.mjs";
import { askFirst, canUse, claudeEnvironment, headers, heldClaude, result, seedSession, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { announcedAgents, seedPeerSetup } from "./peer-fixture.mjs";
import { sessionOf } from "./engine.mjs";
import { digest, encode, engineFeed, envelope as signEnvelope, keypair, releaseProgram, target, targets } from "./install-media.mjs";
import { saveItems } from "./queue-store.mjs";
import { envelope, releaseReturnMs, firstPreparationMs, keeperTrialMs, privateWindowsHome, box, fixtureReleaseFeed, pairedUpdateComputers, referenceMailCodec, releaseMailPeer } from "./updates-fixture.mjs";

import "./update-helper.mjs";
import { retireOpenFile } from "./rental-disk.mjs";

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

function swiftHelperRelease(t, ...options) {
  if (process.platform !== "darwin") return t.skip("Requires the Mac Helper.");
  const swift = process.env.KUVO_UPDATE_HELPER_BIN;
  if (!swift) return t.skip("Set KUVO_UPDATE_HELPER_BIN to the debug Mac Helper.");
  return macHelperRelease(t, swift, ...options);
}

test("the disposable Mac Helper itself restarts the foreground resident after a signed release switch", { timeout: releaseReturnMs + firstPreparationMs }, t => swiftHelperRelease(t));

test("a replaced signed Mac Helper leaves for its selected bundle and the next Helper confirms", { timeout: releaseReturnMs + firstPreparationMs }, t => swiftHelperRelease(t, true));

test("a release whose Mac Helper can't read the Keychain items goes back by itself with the keys kept", { timeout: releaseReturnMs + 3 * keeperTrialMs + firstPreparationMs }, t => swiftHelperRelease(t, true, "refused"));

test("a release tried while the Mac's Keychain is locked is confirmed once it's unlocked", { timeout: releaseReturnMs + keeperTrialMs + firstPreparationMs }, t => swiftHelperRelease(t, true, "locked"));

for (const [ends, program] of [["without an error", "/usr/bin/true"], ["with an error", "/usr/bin/false"]]) {
  test(`a release whose Mac Helper ends at once ${ends} goes back by itself, and a later one still installs`, { timeout: 2 * releaseReturnMs + 2 * keeperTrialMs + firstPreparationMs }, t => swiftHelperRelease(t, true, "readable", program));
}

const helperExecutable = "Contents/MacOS/Kuvo Helper";
const helperID = "run.kuvo.code.updatetrial.box";

/** Kuvo Helper's bundle around `program`, signed for this test alone: its files, as a release lists them. */
function signHelper(bundle, program, build, env) {
  write(path.join(bundle, helperExecutable), fs.readFileSync(program), { mode: 0o700 });
  write(path.join(bundle, "Contents/Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
  <plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>${helperID}</string>
  <key>CFBundleExecutable</key><string>Kuvo Helper</string>
  <key>CFBundleName</key><string>Kuvo Helper</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>${build}</string>
  <key>KuvoHelperRenews</key><true/>
  </dict></plist>`);
  const signed = spawnSync("/usr/bin/codesign", ["--force", "--sign", "-", "--identifier", helperID, bundle], { env, encoding: "utf8" });
  assert.equal(signed.status, 0, signed.stderr);
  return Object.fromEntries([helperExecutable, "Contents/Info.plist", "Contents/_CodeSignature/CodeResources"].map(name => [name, digest(fs.readFileSync(path.join(bundle, name)))]));
}

/** What the Helper starts, where a shell stands in for it: the shell stays, as its parent. */
const standInServes = ["-c", '/bin/sh "$0" serve; exit $?'];
const standInKeeps = ["-c", '/bin/sh "$1" keep & keeper=$!; trap "kill $keeper" TERM; wait'];

// The loopback sandbox refuses to execute setuid programs. The shell keeper
// needs ps to identify its own resident. Give just this fixture an ordinary
// executable, signed locally like the Helper stand-in.
function keeperTools(tools, env) {
  if (process.platform !== "darwin") return;
  const ps = path.join(tools, "ps");
  write(ps, fs.readFileSync("/bin/ps"), { mode: 0o700 });
  execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", ps], { env, stdio: "pipe" });
}

// A timed-out test can still be waiting for a Helper to exit. Its finally
// hasn't run when Node starts tearing down the bench, including serve.json.
// Register first so the same shutdown runs before the home goes away.
function beforeBenchCleanup(t) {
  let stop;
  t.after(() => stop?.());
  return action => {
    let done;
    stop = () => done ??= action();
    return stop;
  };
}

/** A resident on trial that waits for its keeper's verdict, its keys read, and answers nothing until then. */
async function onTrial(run, earlier, why) {
  const record = await until(() => {
    try {
      const [pid, , step] = fs.readFileSync(path.join(run, "serve.step"), "utf8").split("\n");
      const record = readJSON(path.join(run, "serve.json"));
      return step === "Waiting for the keeper" && record.pid === Number(pid) && record.pid !== earlier && record;
    } catch { return false; }
  }, why, 25000);
  await assert.rejects(request(record, "GET", "kuvo/setup", undefined, {}, 1000), "it answered before its keeper confirmed it");
  assert.ok(fs.existsSync(path.join(run, "previous")), "nothing confirmed it yet");
  return record;
}

// `endsAtOnce`: the program the next release's Helper is instead, which never starts its keeper.
// `keys`: what the next release's Helper finds. It can read the items (`readable`), they trust only
// the build before it, as after a change of signing certificate (`refused`), or the Keychain is
// locked as it starts (`locked`).
async function macHelperRelease(t, swift, renew = false, keys = "readable", endsAtOnce = undefined) {
  const binary = boxBinary();
  if (process.platform !== "darwin") return t.skip("This is the Mac Helper's native foreground resident.");
  const cleanup = beforeBenchCleanup(t);
  const { computer, relay } = await bench(t);
  const here = await computer("Helper signed switch");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  write(path.join(home, "box/kind"), "mac\n");
  const previous = "0.8.0-beta.1", current = "0.8.0", next = "0.8.1", engineVersion = "2.2.6";
  const old = `versions/${previous}-111111111111/bin`, selected = `versions/${current}-222222222222/bin`;
  const helperBundle = path.join(here.env.HOME, "debug-helper", "Kuvo Helper.app");
  // (Without the real one, a shell stands in for it: what counts is which release's bundle it's in.)
  const helperBuild = (build, program = swift ?? "/bin/bash") => signHelper(helperBundle, program, build, here.env);
  let bundleFiles = helperBuild(1);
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
  if (renew || !swift) bundleFiles = helperBuild(2, endsAtOnce);
  const packed = (folder, version) => {
    writeTree(folder, version);
    const tar = path.join(release, `signed-${version}.tar`);
    assert.equal(spawnSync("tar", ["cf", tar, "-C", folder, "box.json", "bin"], { timeout: 90000 }).status, 0);
    return gzipSync(fs.readFileSync(tar), { level: 1 });
  };
  const packBytes = packed(tree, next);
  // The release after one whose Helper doesn't start, with a Helper that does.
  const later = "0.8.2", laterTree = path.join(release, "later");
  if (endsAtOnce) bundleFiles = helperBuild(3);
  const laterBytes = endsAtOnce && packed(laterTree, later);
  const engine = await engineFeed(t, path.join(release, "engine"), undefined, { damageFirst: false });
  const key = keypair();
  let offered = false, signed, checks = 0, checkedAfterTrial = false;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") {
      checks++;
      if (!fs.existsSync(path.join(run, "previous"))) checkedAfterTrial = true;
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
  keeperTools(tools, here.env);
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
    t.signal.throwIfAborted();
    const child = launch(path.join(home, "bin/Kuvo Helper.app", helperExecutable), [...standInServes, shell], env, home);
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
  const startRealHelper = () => {
    t.signal.throwIfAborted();
    return launch(path.join(home, "bin/Kuvo Helper.app", helperExecutable), ["keep", "--home", home, "--test-keychain", keychain, "--test-keychain-password", given, "--test-look-every", looks], env, home);
  };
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
      while (!stopped && !t.signal.aborted) {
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
  const stop = cleanup(async () => {
    write(path.join(run, "off"), "");
    if (!swift) helperChild?.child.stdin.end();
    await Promise.all([helperChild?.stop(), judge?.stop()]);
    if (keychainCreated) assert.equal(security("delete-keychain", keychain).status, 0);
  });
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
    if (!swift) {
      const waiting = await onTrial(run, undefined, diagnostics);
      assert.equal(fs.readFileSync(path.join(run, "previous"), "utf8").trim(), old);
      // (Its parent is a Helper to it, as on a Mac's own Kuvo.)
      judge = launch("/bin/sh", [...standInKeeps, path.join(home, "bin/Kuvo Helper.app", helperExecutable), shell], env, home);
      assert.equal((await ready()).pid, waiting.pid);
    }
    const before = await ready();
    const identity = renew && (await request(before, "GET", "kuvo/setup")).json.you?.key;
    if (renew) assert.ok(identity, "the first Helper must supply its fixture link identity");
    const items = keys === "refused" && ["key", "secret", "sign"].map(account => listed("phone-link", account));
    await until(() => !fs.existsSync(backup), "the old data copy should go while the Helper's resident answers");
    assert.equal(fs.readFileSync(rollback, "utf8"), "the trial's saved data");
    await until(() => fs.existsSync(path.join(run, "box.pid")), diagnostics);
    await until(() => !fs.existsSync(path.join(run, "previous")), () => "the separate shell guard must confirm\n" + diagnostics(), keeperTrialMs);
    assert.equal(readJSON(serve).pid, before.pid);
    const state = path.join(run, "update.json");
    // Confirming a trial triggers another check. The earlier round can
    // already be saved and the updater idle in between the two.
    await until(async () => checkedAfterTrial && fs.existsSync(state) && readJSON(state).round &&
      (await request(before, "GET", "kuvo/update")).json.updating === null,
      "the automatic 404 check for the confirmed release should finish");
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
        // The Helper from before starts the new release's server, which reads the keys through it:
        // that decides nothing.
        await onTrial(run, before.pid, diagnostics);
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
    await stop();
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

for (const move of ["resident", "turn"]) {
  test(move === "resident"
    ? "a sandbox hands its agent over when the disk moves the running resident"
    : "a sandbox finishes a long turn before switching even when the disk replaces the turn lock",
    { timeout: releaseReturnMs + firstPreparationMs }, t => {
      if (process.platform !== "linux") return t.skip("Linux rental disk");
      return heldAcrossSwitch(t, "shell", undefined, false, undefined, move);
    });
}

// Enrol the disposable computer with a loopback broker before the shell takes over.
async function sandboxService(t, here) {
  const local = here.start();
  const { setup, you } = (await request(await local.ready(), "GET", "kuvo/setup")).json;
  await local.stop();
  assert.ok(setup && you.key);
  const broker = createServer((req, res) => {
    req.resume();
    res.end(JSON.stringify({ paid: true, mayWork: true, demandRevision: 1, serverAt: 1, paidUntil: 3600001 }));
  });
  broker.listen(0, "127.0.0.1");
  await once(broker, "listening");
  t.after(() => { broker.close(); broker.closeAllConnections(); });
  write(path.join(here.home, "run/rental-broker.json"), encode({
    rental: "sbx_test", computer: you.key, setup, enrolled: true,
    broker: Buffer.alloc(32, 7).toString("base64url"), nonce: 0, revision: 0, demand_revision: 0,
  }));
  return { KUVO_RENTAL_ID: "sbx_test", KUVO_RENTAL_BROKER: `http://127.0.0.1:${broker.address().port}` };
}

async function heldAcrossSwitch(t, keeper, predecessor, changedPlugin = false, quit = undefined, move = undefined) {
  const binary = boxBinary();
  if (!move && process.platform !== "darwin") return t.skip("A signed switch of the native box, with the Mac's engine build.");
  const cleanup = beforeBenchCleanup(t);
  const { computer, relay } = await bench(t);
  const here = await computer(`Held across a ${keeper} switch`);
  const service = move && await sandboxService(t, here);
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  const helperBundle = keeper === "helper" && path.join(here.env.HOME, "debug-helper", "Kuvo Helper.app");
  // (A shell in its bundle stands in for Kuvo Helper: a trial counts only under the selected release's.)
  const bundleFiles = helperBundle && signHelper(helperBundle, "/bin/bash", 1, here.env);
  if (helperBundle) write(path.join(home, "box/kind"), "mac\n");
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
    if (helperBundle) fs.cpSync(helperBundle, path.join(folder, "bin/Kuvo Helper.app"), { recursive: true });
    write(path.join(folder, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: engineVersion,
      files: Object.fromEntries(Object.entries(files).map(([file, bytes]) => [file, digest(bytes)])),
      ...(helperBundle && { bundles: { "bin/Kuvo Helper.app": bundleFiles } }) }));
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
  const packBytes = gzipSync(fs.readFileSync(tar), { level: 6 });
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
    packs: { [target]: pack }, [process.platform]: { [process.arch === "arm64" ? "aarch64" : "x86_64"]: engine.build } }, key));
  const tools = path.join(here.env.HOME, "tools");
  if (keeper !== "rust") keeperTools(tools, here.env);
  write(path.join(tools, "launchctl"), '#!/bin/sh\ntouch "$HOME/launchd-contacted"\nexit 1\n', { mode: 0o700 });
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const claude = claudeEnvironment(binary, home, here.env, { turns: true });
  const test = { KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", PATH: `${tools}:${claude.PATH}`, KUVO_TEST_KEEP_ROUND: "1",
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_RELEASE_FEED: `${url}/boxes.json`,
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_UNINSTALL_TOOLS: tools };
  const env = { ...claude, ...test, ...service, HOME: here.env.HOME, KUVO_HOME: home };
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
  const startHelper = () => {
    t.signal.throwIfAborted();
    const child = launch(path.join(home, "bin/Kuvo Helper.app", helperExecutable), [...standInServes, shell], env, home);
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
  const stop = cleanup(async () => {
    write(path.join(run, "off"), "");
    started?.child.stdin.end();
    // The Helper may still be waiting for this child. Stop them together,
    // including a replacement that didn't yet answer ready().
    let record;
    try { record = readJSON(serve); } catch {}
    const pids = record && fixtureProcess(home, env, record) ? [record.pid] : [];
    await Promise.all([started?.stop(), judge?.stop(), stopPids(pids)]);
    await stopFixtureHolders(home);
  });
  try {
    if (keeper === "helper") {
      started = startHelper();
      judge = launch("/bin/sh", [...standInKeeps, path.join(home, "bin/Kuvo Helper.app", helperExecutable), shell], env, home);
    } else if (keeper === "shell") {
      judge = launch("/bin/sh", [shell, "keep"], env, home);
    } else {
      judge = boxCommand(predecessor ? boxBinary(predecessor) : binary, home, env, relay, ["keep"]);
    }
    const first = await ready();
    const asked = await request(first, "POST", route + "/prompt", { id: "msg_held_switch", text: "ask me before the update" }, headers);
    assert.equal(asked.status, 200, asked.text);
    const forms = async listener => (await request(listener, "GET", route + "/form", undefined, headers)).json?.data ?? [];
    const [question] = await until(async () => { const open = await forms(first); return open.length && open; }, "the turn should be waiting on its question");
    const held = await until(() => heldClaude(home, session), "Claude's holder should be recorded");
    const state = path.join(run, "update.json");
    const queue = path.join(run, "work-queue");
    let item, bot, setup, oldFiles;
    if (predecessor) {
      setup = (await request(first, "GET", "kuvo/setup")).json;
      const added = await request(first, "POST", "kuvo/work-queue/items", { title: "Rehearsal work", operation: "rehearsal-work" }, headers);
      assert.equal(added.status, 200, added.text);
      item = added.json.item.id;
      const saved = await request(first, "GET", "kuvo/work-queue/items/" + item);
      assert.equal(saved.status, 200, saved.text);
      assert.equal(saved.json.item.title, "Rehearsal work");
      const made = await request(first, "POST", "kuvo/bots", { name: "Rehearsal bot", request: "rehearsal-bot", model: { providerID: "claude-code", id: "opus" } }, headers);
      assert.equal(made.status, 201, made.text);
      bot = made.json.id ?? made.json.bot?.id;
      assert.ok(bot, made.text);
      await until(() => pending.length, "the released resident checks for updates without being asked");
      // Through beta.103 the list lived in files. The public update leaves
      // those files alone and starts an empty database.
      if (!fs.existsSync(path.join(queue, "queue.db"))) {
        oldFiles = fs.readdirSync(queue, { recursive: true })
          .map(name => path.join(queue, name)).filter(file => fs.statSync(file).isFile())
          .map(file => [file, fs.readFileSync(file)]);
        assert.ok(oldFiles.some(([, bytes]) => bytes.includes(item)), "the previous release saved the item");
      }
    } else {
      await until(async () => checks > 0 && fs.existsSync(state) && readJSON(state).round &&
        (await request(first, "GET", "kuvo/update")).json.updating === null, "its first automatic check should finish");
    }
    const finishTurn = async (listener, form) => {
      const replied = await request(listener, "POST", `${route}/form/${encodeURIComponent(form.id)}/reply`, { answer: { q0: "Tea" } }, headers);
      assert.equal(replied.status, 200, replied.text);
      return until(async () => { const all = await transcript(listener, route); return all.at(-1)?.outcome === "succeeded" && all; },
        () => `the turn should finish after its answer\n${log()}`, 20000);
    };
    if (move) {
      assert.ok(!fs.existsSync(path.join(run, "keeper-resident.json")));
      retireOpenFile(home, first.pid, path.join(home, move === "resident" ? "bin/kuvo-box" : "run/.rental-turns.lock"));
      // An agent stays under its holder between turns. Isolate handover from turn exclusion.
      if (move === "resident") await finishTurn(first, question);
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
      if (move === "turn") {
        await until(() => fs.existsSync(path.join(run, "fleet-ready.json")), log, firstPreparationMs);
        await staysAt(`versions/${current}-222222222222/bin`, selected, "the update switched during a held turn");
        await finishTurn(first, question);
        await request(first, "POST", "kuvo/update", { now: true });
      }
      await until(() => selected() === selects, () => `the switch should select ${next}\n${log()}`, releaseReturnMs);
      if (keeper === "helper") {
        // What Kuvo Helper does when its server ends: it starts the selected one.
        assert.equal((await started.exited).code, 0, log());
        started = startHelper();
      }
    }
    const second = await ready(first.pid);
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
      const list = await queueReady((method, route) => request(second, method, route, undefined, headers), "kuvo/work-queue?owner=all");
      const saved = await request(second, "GET", "kuvo/work-queue/items/" + item);
      if (oldFiles) {
        assert.deepEqual(list.json.items, []);
        assert.equal(saved.status, 404, saved.text);
        for (const [file, bytes] of oldFiles) assert.deepEqual(fs.readFileSync(file), bytes, path.relative(queue, file));
      } else {
        assert.equal(saved.status, 200, saved.text);
        assert.equal(saved.json.item.title, "Rehearsal work");
      }
      const bots = await request(second, "GET", "kuvo/bots");
      assert.ok(bots.json.bots.some(row => row.id === bot && row.name === "Rehearsal bot"), bots.text);
      assert.equal((await request(second, "GET", "kuvo/setup")).json.setup, setup.setup);
    }
    const kept = await until(() => { const record = heldClaude(home, session); return record?.generation > held.generation && record; },
      () => `the new resident should take up Claude's holder\n${JSON.stringify(heldClaude(home, session))}\n${log()}`, 20000);
    assert.deepEqual([kept.pid, kept.child], [held.pid, held.child]);
    if (move) {
      assert.equal((await transcript(second, route)).at(-1).outcome, "succeeded");
      resident = second;
      return;
    }
    let seen;
    const still = await until(async () => { seen = { forms: await forms(second), rows: await transcript(second, route) }; return seen.forms.find(form => form.id === question.id); },
      () => `its question should still be waiting\n${JSON.stringify(seen).slice(0, 3000)}\n${log()}`, 60000);
    const rows = await finishTurn(second, still);
    if (quit) {
      await until(async () => (await transcript(second, route)).some(row => row.type === "user" && row.text === "and this after"),
        () => `the waiting message should go out after the turn\n${log()}`, 20000);
    }
    assert.ok(rows.filter(row => row.type === "idle").every(row => row.outcome === "succeeded"), JSON.stringify(rows.filter(row => row.type === "idle")));
    assert.ok(rows.some(row => row.type === "user" && row.text?.includes("Tea or coffee?\nTea")), JSON.stringify(rows.filter(row => row.type === "user")));
    assert.ok(rows.some(row => row.type === "assistant" && row.content?.some(part => part.text === "After the answer.")));
    resident = second;
  } finally {
    await stop();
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
    updating: null, blocked: "Kuvo updates automatically only in its usual folder on this computer.",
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
    const empty = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "the installed release counts on the first check");
    assert.deepEqual(empty, { ...expectedBase, last: { at: empty.last.at, result: "failed", message: "The update list wasn’t found (404)." }, updating: null });
    assert.ok(empty.last.at >= at && empty.last.at <= Date.now());
    const round = readJSON(state).round;
    assert.deepEqual(await look(), { check: "failed", at: empty.last.at, problem: undefined });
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
    checks[2].end(encode(envelope({ ...body, version }, key)));
    const equal = await waitStatus(s => s.updating === null, "the installed release is checked");
    assert.equal(equal.last.result, "current");
    assert.equal(equal.latest, version);
    await begin(true);
    await until(() => checks.length === 4, "a second check of the same channel");
    checks[3].end(encode(envelope({ ...body, version: older }, key)));
    const stale = await waitStatus(s => s.updating === null, "older signed release is checked");
    assert.equal(stale.last.result, "failed");
    assert.match(stale.last.message, /older/);
    assert.equal(stale.latest, version);
    assert.equal((await look()).check, "failed");
    await begin(true);
    await until(() => checks.length === 5, "the signed list goes missing");
    checks[4].writeHead(404).end();
    const missing = await waitStatus(s => s.updating === null, "missing list is checked");
    assert.equal(missing.last.result, "failed");
    assert.equal(missing.latest, version);
    assert.equal((await look()).check, "failed");
    await begin(true);
    await until(() => checks.length === 6, "fresh signed check is in flight");
    checks[5].end(encode(envelope(body, key)));
    await until(() => packs.length === 1, "pack response is held open");
    const downloading = await waitStatus(s => s.updating === "downloading", "actual pack download is underway");
    assert.equal(downloading.latest, fresh);
    assert.equal((await look()).check, "found");
    assert.equal((await sendNow()).status, 409);
    assert.equal(checks.length, 6);
    assert.equal(packs.length, 1);
    packs[0].end("different bytes from the signed digest");
    const failed = await waitStatus(s => s.last?.result === "failed" && s.updating === null, "damaged signed pack failure is settled");
    assert.deepEqual(failed.last, { at: failed.last.at, result: "failed", message: "The release's files aren't what it says." });
    assert.deepEqual(readJSON(state).last, failed.last);
    await child.stop();
    // As if the keeper died after saving the failure but before clearing its step.
    const step = path.join(home, "run/keeper-update-step");
    write(step, "downloading");
    child = start();
    resident = await child.ready();
    await until(() => checks.length === 7, "the restarted keeper checks immediately");
    assert.ok(!fs.existsSync(step));
    const checking = await status();
    assert.deepEqual(checking.last, failed.last);
    assert.equal(checking.updating, "checking");
    checks[6].writeHead(404).end();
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
  await until(() => fs.existsSync(run("update.json")) && readJSON(run("update.json")).last?.result === "failed", () => first.log());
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
  // A running writer can see a switch begin. New candidates do not connect
  // at all before confirmation (updates-trial), but a peer that is already
  // connected must still be kept out of work placement during the switch.
  write(trial, previous + "/bin");
  // The children are at work, so a stop that reaches one ends its turn.
  for (const [computer, children] of [[main, [mainChild, mainToolChild]], [member, [memberChild, memberToolChild]]]) {
    for (const child of children) await computer.agents.holdTurn(child);
  }
  const peerKey = (await request(returning, "GET", "kuvo/setup")).json.you.key;
  const announced = path.join(main.home, "run/peer-agents.json");
  const facts = () => fs.existsSync(announced) && announcedAgents(main.home)[peerKey]?.computer;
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
    try { return announcedAgents(member.home)[mainKey]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "the returning resident should know the confirmed main");
  const codec = await referenceMailCodec(t);
  const fromMain = mailBetween(relay, codec, main, member);
  const fromMember = mailBetween(relay, codec, member, main);
  const mail = from => from === main ? fromMain : fromMember;
  const sendAndCheck = async (from, to, fields, why) => {
    const id = (fields.call ?? fields.rows).id;
    const before = relay.delivered.length;
    mail(from).send(fields);
    await until(() => mail(to).sent(before).some(({ delivered }) => delivered?.id === id && delivered.ok === true), why);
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
    const inFlight = { call: { id, from: lead, made: at, at, ...call } };
    mail(from).send(inFlight);
    calls.push({ id, file, from, to, child, inFlight, result: () => doneRow(to.home, "call", id)?.at });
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
  for (const [from, to] of [[main, member], [member, main]]) {
    for (const suffix of ["First", "Second"]) {
      const id = `rws_trialBarrier${suffix}`;
      await sendAndCheck(from, to, { rows: { id, at: Date.now(), leads: {} } },
        "the remote-work actor should acknowledge the row snapshot during the trial");
    }
  }
  for (const { saved, to, child } of requested) {
    assert.equal(readJSON(saved).sentTo, undefined);
    assert.equal(to.agents.cancels(child), 0);
  }
  for (const { id, file, to, child } of calls) {
    assert.equal(readJSON(file).sentTo, undefined, "the held call must not be marked sent");
    assert.equal(doneRow(to.home, "call", id), undefined, "an in-flight call must not be accepted on trial");
    assert.equal(to.agents.cancels(child), 0);
  }

  // The returning computer must tell its peer that the trial is over before sending work.
  // The relay delivers these packets in order, but their resident actors run independently.
  const returningCall = calls.find(({ to }) => to === main);
  const fromReturning = fromMember.sent;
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
  await until(() => calls.every(({ result }) => result()),
    () => "the saved work calls should reach the actual resident adapter after confirmation: " + JSON.stringify(calls.map(({ id, file, result }) => ({
      id, completed: result(), pending: fs.existsSync(file) ? readJSON(file) : null,
    }))), 20000);
  for (const { from, to, child, inFlight } of calls) {
    // A caller retries the same call in fresh mail. The original packet already counted on trial.
    await sendAndCheck(from, to, inFlight, "the receiver should acknowledge the previously held call");
    await until(() => to.agents.cancels(child) > 0, "the real stop call must take effect after confirmation");
    assert.equal(to.agents.cancels(child), 1, "the real stop call must take effect once");
  }
  for (const { from, to, lead, child, saved } of requested) {
    await until(() => !fs.existsSync(saved), "the caller's real work call must settle", 20000);
    const heard = () => from.agents.prompts().filter(text => text.includes(`Stopped "${child}".`));
    await until(() => heard().length > 0, "the caller's lead should hear the actual result", 20000);
    await staysAt(1, () => heard().length, "the caller's lead should hear it once");
    assert.equal(to.agents.cancels(child), 1);
    const id = path.basename(saved, ".json");
    assert.ok(doneRow(to.home, "call", id)?.at);
    const original = mail(from).sent().find(value => value.call?.id === id);
    assert.ok(original, "the real caller's packet was delivered");
    await sendAndCheck(from, to, { call: original.call }, "a repeated actual call receives its saved receipt");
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
  const { updateEnv, downloaded, releasePack } = await fixtureReleaseFeed(t, Buffer.from("a pack that can't be unpacked"), { holdPack: true });
  for (const peer of [main, member]) write(path.join(peer.home, "bin/box-version"), "0.8.0-beta.1\n");
  // (Held as a kernel lock by another process, as the keeper's repair holds it.)
  const lock = path.join(member.home, "run", ".release-staging.lock");
  fs.mkdirSync(path.dirname(lock), { recursive: true });
  const holder = spawn("/usr/bin/python3", ["-c", "import fcntl,sys; f=open(sys.argv[1],'a'); fcntl.flock(f, fcntl.LOCK_EX); print('held', flush=True); sys.stdin.read()", lock], { stdio: ["pipe", "pipe", "inherit"] });
  t.after(() => holder.kill());
  await once(holder.stdout, "data");
  await Promise.all([main.start(binary, updateEnv).ready(), member.start(binary, updateEnv).ready()]);
  const failure = path.join(member.home, "run", "fleet-cannot.json");
  // The keeper marks the download before asking for the pack and clears the step after preparation.
  const step = path.join(member.home, "run", "keeper-update-step");
  await until(() => downloaded() >= 2 && fs.existsSync(step), "both computers must fetch the release");
  releasePack();
  await until(() => !fs.existsSync(step), "the member never finished its attempt with the staging lock held");
  const held = fs.existsSync(failure) ? readJSON(failure) : undefined;
  assert.notEqual(held?.reason, "operation would block", "a held lock must not be recorded as the release's failure");
  holder.stdin.end();
  await once(holder, "exit");
  // Let go, it prepares the release again by itself: this pack can't be unpacked, which it records.
  // (Mostly at once. Where nothing else wakes the updater, on its next look: up to 30 seconds.)
  const after = await until(() => fs.existsSync(failure) && readJSON(failure), "the member must try the release again by itself", 45000);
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
    // (A debug box is close to the 100 MB sign-box.mjs lets 0.8.0 be.)
    const bytes = gzipSync(fs.readFileSync(tar), { level: 3 });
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
  const others = path.join(release, "others.tar.gz");
  write(others, gzipSync("pack"));
  const entries = Object.values(targets).flatMap(name => [
    "--target", name, name === target ? file : others, `https://example.invalid/${name === target ? "target" : name}.tar.gz`,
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
// there, before anyone signs in. So the keeper has launchd start it again, outside cron's group. An agent's
// shell runs at low priority, which macOS lets nobody but root raise: the same goes for a keeper started there.
for (const [what, { group, refuses, low, moves }] of Object.entries({
  "is started again by launchd": { group: "com.vix.cron", moves: true },
  "stays where launchd won't start it": { group: "com.vix.cron", refuses: true, moves: false },
  "stays where cron didn't start it": { group: "run.kuvo.code.machine", moves: false },
  "is started again by launchd from an agent's shell, at its low priority": { group: "run.kuvo.code.machine", low: true, moves: true },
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
  // How low it runs, also where this test runs from an agent's shell itself: a job of launchd's doesn't.
  write(path.join(tools, "ps"), `#!/bin/sh
[ "$1 $2" = "-o nice=" ] || exec /bin/ps "$@"
if [ -e "${moved}" ]; then echo 0; else echo ${low ? 20 : 0}; fi
`, { mode: 0o700 });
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
    assert.equal(did.includes("bootstrap"), Boolean(moves || refuses));
    assert.equal(fs.existsSync(path.join(run, "keeper-job.plist")), false);
  } finally {
    const last = recorded();
    await keeper.stop();
    if (last && last !== keeper.child.pid && alive(last).includes(keep)) process.kill(last, "SIGTERM");
    // A keeper's own children outlast it by a moment, and still write in its folder.
    await until(() => !spawnSync("/bin/ps", ["-axww", "-o", "command="], { encoding: "utf8" }).stdout.includes(root), "what the keeper started ends");
  }
});

// The stored bridge (a TypeScript release older computers update through) stages the signed Rust pack.
// Add the test producer's part without racing the actual engine/agent background writers.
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
  const task = id => ({ tasks: [{ id, since: Date.now() }] });
  saveRunning(here.home, {
    ses_backgroundOnly: task("task_finished"), [work[1].id]: task("task_alreadyCounted"),
    ses_expired: { tasks: [{ id: "task_expired", since: now - 7 * 3_600_000 }] },
  });
  const withBackground = await read();
  assert.equal(withBackground.background, 1);
  assert.equal(withBackground.working, 25, "the working session outside the first twenty is counted once");
  saveRunning(here.home, {});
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
    saveRunning(here.home, { ses_backgroundOnly: task("task_background") });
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
  const fixture = process.env.KUVO_CONFORMANCE_AGENT_FIXTURE_BIN;
  if (!fixture && process.env.KUVO_CONFORMANCE_AGENT_FIXTURE !== "1") {
    return t.skip("Use the agent-runtime-fixture build for the plan-limit source stand-in.");
  }
  const { computer, relay } = await bench(t);
  const here = await computer("Helper account rings", fixture ? boxBinary(fixture) : undefined);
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
  const task = id => ({ tasks: [{ id, since: Date.now() }] });
  saveRunning(here.home, { [session.id]: task("task_local"), ses_orphan: task("task_orphan") });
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
    saveRunning(here.home, {});
    // The engine's next session event observes the new background inventory too (the Rust box
    // follows the inventory itself).
    let changed;
    do { changed = await frames.next(); assert.equal(changed.done, false); } while (changed.value.busy);
    assert.equal(changed.value.working, 0);
    assert.equal(changed.value.background, 0);
  } finally { events.close(); }
});
