// The Mac's app, updated by its computer's own Kuvo as on Windows and Linux
// (docs/architecture/updates-unstoppable.md, "The Mac").
//
// Real: the keeper, the box and their signed releases; the app's folder; bundles signed (ad hoc) and opened
// by macOS, in an Applications folder of the test's own, swapped in place; a web server in place of GitHub.
// A stand-in: the bundle's program (`kuvo-app-stand-in`), which opens no window, and does what the app does
// on a Mac: it says where it is and that it's open, and as Restart to Update is pressed it starts its own
// program to bring it back. An administrator is a script of the test's that makes the folder writable for
// as long as what's run as one runs.
//
//   KUVO_BOX_BIN=… KUVO_CONFORMANCE_APP_BIN=<kuvo-app-stand-in> node --test --test-concurrency=1 protocol/conformance/app-updates-mac.test.mjs
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";

import { readJSON, request, until, write } from "./adapter.mjs";
import { digest } from "./install-media.mjs";
import { computer } from "./installed-app.mjs";

const mac = process.platform === "darwin";
// For the run in the user's own Terminal (~/.kuvo-code-build/mac-update-proof/prove-updater.sh): the bundles
// signed with this identity (the Developer ID), with the hardened runtime, as Kuvo's app is; the app in this
// Applications folder (/Applications); and an administrator who is asked for their password, as a person is.
const SIGN = process.env.KUVO_TEST_MAC_SIGN;
const APPLICATIONS = process.env.KUVO_TEST_MAC_APPLICATIONS;
const REAL_ADMIN = process.env.KUVO_TEST_MAC_REAL_ADMIN === "1";
const skip = !mac && "the Mac's app is a Mac's";
const lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/** Signs a bundle: ad hoc, or as the run in the user's Terminal says. */
const sign = app => execFileSync("/usr/bin/codesign", SIGN ? ["--force", "--sign", SIGN, "--options", "runtime", "--timestamp", app] : ["--force", "--sign", "-", app], { stdio: "ignore" });

/** A bundle of `version` in `folder`, which opens as `opens` says (`stays`, `crashes`, `hangs`, `lies`), signed
 *  ad hoc. Its ID is the computer's own, so no other test's app is ever taken for it. */
function bundle(pc, version, opens = "stays", folder = pc.made) {
  const app = path.join(folder, `${version}-${opens}`, "Kuvo Test.app");
  fs.rmSync(path.dirname(app), { recursive: true, force: true });
  write(path.join(app, "Contents/Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>CFBundleExecutable</key><string>kuvo</string>
	<key>CFBundleIdentifier</key><string>${pc.id}</string>
	<key>CFBundleName</key><string>Kuvo Test</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>${version}</string>
	<key>LSMinimumSystemVersion</key><string>${opens === "future" ? "99.0" : "13.0"}</string>
	<key>LSUIElement</key><true/>
	<key>KuvoUpdates</key><true/>
</dict></plist>
`);
  write(path.join(app, "Contents/MacOS/kuvo"), fs.readFileSync(process.env.KUVO_CONFORMANCE_APP_BIN), { mode: 0o755 });
  write(path.join(app, "Contents/Resources/test-stand-in"), `stand-in ${version} ${opens === "future" ? "stays" : opens}\n`);
  write(path.join(app, "Contents/Resources/test-app-folder"), pc.appFolder);
  if (!REAL_ADMIN || pc.shared) write(path.join(app, "Contents/Resources/test-admin"), pc.admin);
  sign(app);
  return app;
}

/** A Mac's computer: its Kuvo runs 0.8.0, and the app of `version` is in its Applications folder. */
async function macComputer(t, { version = "0.8.0", opens = "stays", admin: needsAdmin = false, shared = false, passwordDelay = 0, env = {} } = {}) {
  const id = `run.kuvo.code.updatetest${process.pid}${Math.floor(Math.random() * 1e6)}`;
  // (Registered before the bench's own, which takes the home away: it runs first.)
  let cleanUp = async () => {};
  t.after(() => cleanUp());
  // Install the bundle and set its folder before the first start. No extra power cut.
  const pc = await computer(t, { app: null, deferStart: true, env: { KUVO_TEST_APP_PROVES: "6000", ...env } });
  const appFolder = path.join(pc.home, "app");
  pc.env.KUVO_TEST_MAC_APP_FOLDER = appFolder;
  if (!REAL_ADMIN) pc.env.KUVO_TEST_MAC_SIMULATE_ADMIN = "1";
  let applications = APPLICATIONS ?? path.join(path.dirname(pc.home), "Applications");
  if (shared && REAL_ADMIN) {
    // A fresh root-owned directory inside the proof's protected folder. Only
    // after root has installed the app may this account change its parent.
    assert.match(applications, /^\/Library\/Kuvo Update Test\.[a-zA-Z0-9]+$/);
    applications = path.join(applications, "Applications");
    execFileSync("/usr/bin/sudo", ["-n", "/bin/mkdir", "-m", "755", applications]);
  }
  const made = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-mac-app-"));
  const admin = path.join(made, "admin.sh");
  // (An administrator: the folder is writable for as long as what's run as one runs. It's run as this
  // account all the same.)
  write(admin, `#!/bin/sh\nsleep ${passwordDelay}\nchmod u+w "${applications}"\n"$@"\ncode=$?\nchmod u-w "${applications}"\necho "$(date +%s) $code" >> "${made}/admin.log"\nexit $code\n`, { mode: 0o755 });
  const mine = { ...pc, id, appFolder, applications, made, admin, shared, seen: new Set() };
  mine.app = path.join(applications, `Kuvo Test ${id.slice(-8)}.app`);
  mine.put = (version, opens, { asAdmin = false } = {}) => {
    fs.mkdirSync(applications, { recursive: true });
    const from = bundle(mine, version, opens);
    if (asAdmin) {
      // (Put there by an administrator: this account can't change it.)
      execFileSync("/usr/bin/sudo", ["-n", "/bin/rm", "-rf", mine.app]);
      execFileSync("/usr/bin/sudo", ["-n", "/usr/bin/ditto", from, mine.app]);
      execFileSync("/usr/bin/sudo", ["-n", "/usr/sbin/chown", "-R", "root:wheel", mine.app]);
      return;
    }
    fs.rmSync(mine.app, { recursive: true, force: true });
    execFileSync("/usr/bin/ditto", [from, mine.app]);
  };
  const optionalRead = read => {
    try {
      return read();
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      return undefined;
    }
  };
  mine.at = () => optionalRead(() => /<key>CFBundleShortVersionString<\/key><string>([^<]+)</.exec(fs.readFileSync(path.join(mine.app, "Contents/Info.plist"), "utf8"))?.[1]);
  mine.read = name => optionalRead(() => fs.readFileSync(path.join(appFolder, name), "utf8").trim());
  mine.kept = () => optionalRead(() => fs.readdirSync(path.join(appFolder, "versions")).sort()) ?? [];
  /** The app opened by macOS, as a person opens it; it's open once it says so. */
  mine.open = async (at = mine.app, { says = true } = {}) => {
    const before = mine.read("open");
    execFileSync("/usr/bin/open", [at]);
    if (!says) return;
    await until(() => mine.read("open") && mine.read("open") !== before, () => `the app should open\n${mine.log()}`, 30000, 50);
    return mine.opened();
  };
  /** The app that said last that it's open. */
  mine.opened = () => {
    const [version, pid] = mine.read("open").split(" ");
    mine.seen.add(Number(pid));
    return { version, pid: Number(pid) };
  };
  /** Asks the app that's open to close, restart (Restart to Update) or quit (⌘Q). */
  mine.ask = (one, what) => write(path.join(appFolder, `test-${one.pid}`), what);
  mine.gone = one => until(() => !runs(one.pid), `the app (${one.pid}) should be gone`, 20000);
  mine.offerMac = (version, opens = "stays") => {
    const from = bundle(mine, version, opens);
    const zip = path.join(made, `app-${version}-${opens}.zip`);
    fs.rmSync(zip, { force: true });
    execFileSync("/usr/bin/ditto", ["-c", "-k", "--keepParent", from, zip]);
    const bytes = fs.readFileSync(zip);
    const unpacked = Number(execFileSync("/usr/bin/du", ["-sk", from], { encoding: "utf8" }).split("\t")[0]) * 1024;
    pc.feed.files.set(`/app-${version}.zip`, bytes);
    pc.offer(version, { apps: { url: `${pc.feed.url}/app-${version}.zip`, sha256: digest(bytes), size: bytes.length, unpacked } });
  };
  mine.ready = version => until(() => mine.kept().includes(`v_${version}`) && mine.read("current") === `v_${version}`, () => `${version} should be ready and chosen\n${mine.log()}`, 90000);
  mine.settled = why => until(() => !mine.read("previous") && !readJSON(path.join(appFolder, "update.json")).trial, () => `${why}\n${mine.log()}`, 60000);
  const log = pc.log;
  mine.log = () => [log(), `app at ${mine.at() ?? "gone"}; kept ${mine.kept().join(" ")}`, ...["current", "previous", "placed", "where", "open", "openings", "updater.json", "update.json", "sparkle"].map(name => `${name}: ${mine.read(name)}`), optionalRead(() => fs.readFileSync(path.join(made, "admin.log"), "utf8")) ?? ""].join("\n");
  cleanUp = async () => {
    // (What macOS opened of the test's app, by the processes it said it is; nothing else.)
    for (const note of [mine.read("openings") ?? "", mine.read("restarting") ?? ""].join("\n").split("\n")) {
      const pid = Number(note.split(" ")[2] ?? note);
      if (pid) mine.seen.add(pid);
    }
    for (const pid of mine.seen) {
      const program = spawnSync("/bin/ps", ["-p", String(pid), "-o", "comm="], { encoding: "utf8" }).stdout.trim();
      if (program.startsWith(fs.realpathSync(path.dirname(pc.home))) || program.startsWith(path.dirname(pc.home)) || program.includes(made) || program.startsWith(mine.app)) try { process.kill(pid, "SIGKILL"); } catch {}
    }
    if (!APPLICATIONS) try { fs.chmodSync(applications, 0o755); } catch {}
    // (Only the test's own app, in a shared Applications folder; as an administrator where one put it there.)
    for (const one of [mine.app, path.join(applications, ".kuvo-update")]) {
      if (APPLICATIONS && fs.existsSync(one) && (one === mine.app || REAL_ADMIN)) {
        if (REAL_ADMIN && !shared) spawnSync("/usr/bin/sudo", ["-n", "/bin/rm", "-rf", one]); else if (!REAL_ADMIN) fs.rmSync(one, { recursive: true, force: true });
      }
    }
    for (const folder of [APPLICATIONS ? path.dirname(mine.app) : applications, made, appFolder]) {
      const found = APPLICATIONS && folder === path.dirname(mine.app) ? [mine.app] : findBundles(folder);
      if (fs.existsSync(folder)) spawnSync(lsregister, ["-u", ...found], { stdio: "ignore" });
    }
    fs.rmSync(made, { recursive: true, force: true });
  };
  if (version) {
    mine.put(version, opens, { asAdmin: (needsAdmin || shared) && REAL_ADMIN });
    if (shared && REAL_ADMIN) {
      execFileSync("/usr/bin/sudo", ["-n", "/usr/sbin/chown", String(process.getuid()), applications]);
      assert.equal(fs.statSync(mine.app).uid, 0);
    }
    // (It was opened before, and said where it is.)
    write(path.join(appFolder, "where"), `${mine.app}\n`);
  }
  pc.start();
  await pc.on("0.8.0");
  return mine;
}

function findBundles(folder) {
  const found = [];
  const walk = (at, depth) => {
    for (const entry of fs.readdirSync(at, { withFileTypes: true })) {
      const full = path.join(at, entry.name);
      if (entry.isDirectory() && fs.existsSync(path.join(full, "Contents/Info.plist"))) found.push(full);
      else if (entry.isDirectory() && depth < 4) walk(full, depth + 1);
    }
  };
  try { walk(folder, 0); } catch {}
  return found;
}

function runs(pid) {
  try { process.kill(pid, 0); return true; } catch (error) { return error.code === "EPERM"; }
}

// MARK: The update

test("pressed Restart to Update, the Mac's app comes back as the new version in the same place, and the one before goes once it opened", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  assert.equal(old.version, "0.8.0");
  await until(() => pc.read("updater.json")?.includes('"updates":true'), () => `the updater should say it updates the app\n${pc.log()}`, 30000);
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  // It's ready beside it: the app that's open goes on as it is, and is told a newer one waits.
  assert.equal(pc.at(), "0.8.0");
  assert.equal(pc.read("previous"), "v_0.8.0");
  const box = await pc.on("0.8.1");
  await until(async () => (await pc.app_(box))?.waiting?.version === "0.8.1", () => `the app should be told 0.8.1 waits\n${pc.log()}`, 30000);
  assert.equal((await pc.app_(box)).installed, pc.at(), "the waiting version is not installed");
  pc.ask(old, "restart");
  await pc.gone(old);
  await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open by itself\n${pc.log()}`, 60000);
  pc.opened();
  assert.equal(pc.at(), "0.8.1");
  await pc.settled("0.8.1 should stay once it opened");
  await until(() => pc.kept().length === 0, () => `the one before should go\n${pc.log()}`, 30000);
  assert.equal(pc.read("placed"), "0.8.1");
  const after = await pc.app_(box);
  assert.deepEqual([after.installed, after.waiting, after.said], ["0.8.1", undefined, undefined]);
});

// MARK: Restart to Update always brings an app back

const restartSkip = skip || (REAL_ADMIN || APPLICATIONS) && "its processes stand in for another account's";
// (A person waits for it. The slowest of these waits 20 s for an app that never quits.)
const SECONDS = 25000;

/** A Mac whose app is open, with 0.8.1 ready and chosen. */
async function waits(t, { opens = "stays", ...options } = {}) {
  const pc = await macComputer(t, options);
  const old = await pc.open();
  pc.offerMac("0.8.1", opens);
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.ready("0.8.1");
  await until(async () => (await pc.app_(box))?.waiting?.version === "0.8.1", () => `the app should be told 0.8.1 waits\n${pc.log()}`, 30000);
  return { pc, old, box };
}

/** A copy of the app that stays open: another account's, as Kuvo is told, or this one's own. */
function copy(t, pc, { account = "another" } = {}) {
  const child = spawn(path.join(pc.app, "Contents/MacOS/kuvo"), ["--another-account"], { stdio: "ignore" });
  const gone = new Promise(resolve => child.once("exit", resolve));
  const close = () => { child.kill("SIGKILL"); return gone; };
  t.after(close);
  if (account === "another") write(path.join(pc.appFolder, "test-another-account"), `${child.pid}\n`);
  return { child, close, runs: () => child.exitCode === null && child.signalCode === null };
}

/** The app is open again as `version`, by itself and within seconds. */
async function comesBack(pc, old, version) {
  await until(() => pc.read("open")?.startsWith(`${version} `) && pc.opened().pid !== old.pid && runs(pc.opened().pid), () => `${version} should open by itself\n${pc.log()}`, SECONDS);
  assert.equal(runs(old.pid), false);
  return pc.opened();
}

const held = async (pc, box, words) => until(async () => words.test((await pc.app_(box))?.held ?? ""), async () => `it should say what kept 0.8.1: ${JSON.stringify(await pc.app_(box))}\n${pc.log()}`, 30000);

test("with Kuvo open in another account, the Mac's app restarts as the new version and that one goes on", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old, box } = await waits(t);
  const other = copy(t, pc);
  pc.ask(old, "restart");
  await comesBack(pc, old, "0.8.1");
  await pc.settled("0.8.1 should stay");
  assert.equal(pc.at(), "0.8.1");
  assert.equal(other.runs(), true);
  // Its program stays on disk for as long as it runs, so macOS can still tell what it is.
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.deepEqual(pc.kept(), ["v_0.8.0"]);
  execFileSync("/usr/bin/codesign", ["--verify", String(other.child.pid)], { stdio: "ignore" });
  assert.deepEqual([(await pc.app_(box)).waiting, (await pc.app_(box)).held], [undefined, undefined]);
  await other.close();
  await until(() => pc.kept().length === 0, () => `the one before should go once nobody runs it\n${pc.log()}`, 90000);
});

test("with Kuvo open in another account, a new version that doesn't open is still put back", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t, { opens: "crashes" });
  const other = copy(t, pc);
  pc.ask(old, "restart");
  await until(() => pc.at() === "0.8.0" && pc.read("current") === "v_0.8.0" && pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `0.8.0 should be back\n${pc.log()}`, 60000);
  assert.equal(other.runs(), true);
});

test("with Kuvo open in another account, the updater puts the new version in place once this one's app is closed", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t);
  copy(t, pc);
  pc.ask(old, "close");
  await pc.gone(old);
  await until(() => pc.at() === "0.8.1", () => `0.8.1 should be put in place\n${pc.log()}`, 40000);
});

test("with a second copy open in the same account, the Mac's app comes back as it was and says why", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old, box } = await waits(t);
  const second = copy(t, pc, { account: "this" });
  pc.ask(old, "restart");
  await until(() => /Another copy of Kuvo was still open/.test(pc.read("held") ?? ""), () => `it should note what was in the way\n${pc.log()}`, SECONDS);
  assert.equal(pc.at(), "0.8.0");
  await second.close();
  const back = await pc.open(pc.app, { says: false }).then(() => comesBack(pc, old, pc.at()));
  if (back.version === "0.8.0") await held(pc, box, /Another copy of Kuvo was still open/);
  // Closed, it's updated as always, and nothing is said any more.
  pc.ask(back, "close");
  await until(() => pc.at() === "0.8.1", () => `0.8.1 should be put in place\n${pc.log()}`, 40000);
  await pc.open();
  await pc.settled("0.8.1 should stay");
  assert.equal((await pc.app_(box)).held, undefined);
});

test("a Mac's app that never quits is ended, and comes back as the new version", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t);
  pc.ask(old, "restart-stuck");
  await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open\n${pc.log()}`, 40000);
  assert.equal(runs(old.pid), false);
});

test("while something else holds the Mac's app, it comes back as it was and says why", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old, box } = await waits(t);
  const holder = spawn(process.env.KUVO_CONFORMANCE_APP_BIN, ["--hold", pc.appFolder], { stdio: ["pipe", "ignore", "pipe"] });
  t.after(() => holder.kill("SIGKILL"));
  await new Promise(resolve => holder.stderr.once("data", resolve));
  pc.ask(old, "restart");
  await comesBack(pc, old, "0.8.0");
  await held(pc, box, /busy with another change/);
});

test("where macOS refuses the exchange, the Mac's app comes back as it was and says why", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old, box } = await waits(t);
  const ready = path.join(pc.appFolder, "versions/v_0.8.1/bundle");
  // (Locked, as Finder locks a file: it can't be moved, whoever asks.)
  execFileSync("/usr/bin/chflags", ["uchg", ready]);
  t.after(() => spawnSync("/usr/bin/chflags", ["-R", "nouchg", ready]));
  pc.ask(old, "restart");
  await comesBack(pc, old, "0.8.0");
  await held(pc, box, /App Management/);
  execFileSync("/usr/bin/chflags", ["nouchg", ready]);
  pc.ask(pc.opened(), "restart");
  await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open once it may\n${pc.log()}`, SECONDS);
});

test("where an administrator says no, the Mac's app comes back as it was and says why", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old, box } = await waits(t, { admin: true });
  fs.chmodSync(pc.applications, 0o555);
  write(pc.admin, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  await until(() => pc.read("updater.json")?.includes('"administrator":true'), () => `an administrator should be needed\n${pc.log()}`, 90000);
  pc.ask(old, "restart");
  await comesBack(pc, old, "0.8.0");
  await held(pc, box, /administrator’s approval/);
  fs.chmodSync(pc.applications, 0o755);
});

test("where no administrator answers, the Mac's app comes back as it was after two minutes", { skip: restartSkip, timeout: 400000 }, async t => {
  const { pc, old, box } = await waits(t, { admin: true, passwordDelay: 1000 });
  fs.chmodSync(pc.applications, 0o555);
  await until(() => pc.read("updater.json")?.includes('"administrator":true'), () => `an administrator should be needed\n${pc.log()}`, 90000);
  pc.ask(old, "restart");
  await pc.gone(old);
  await new Promise(resolve => setTimeout(resolve, 110000));
  assert.equal(pc.opened().pid, old.pid, "an administrator has a while");
  await comesBack(pc, old, "0.8.0");
  await held(pc, box, /administrator’s approval/);
  fs.chmodSync(pc.applications, 0o755);
});

test("with Kuvo open in another account, an administrator's update keeps the version it runs until it's closed", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t, { admin: true });
  const other = copy(t, pc);
  fs.chmodSync(pc.applications, 0o555);
  await until(() => pc.read("updater.json")?.includes('"administrator":true'), () => `an administrator should be needed\n${pc.log()}`, 90000);
  const finished = times => until(() => fs.existsSync(path.join(pc.made, "admin.log")) && fs.readFileSync(path.join(pc.made, "admin.log"), "utf8").trim().split("\n").length === times, "what was run as an administrator should end", 30000);
  const kept = path.join(pc.applications, ".kuvo-update");
  pc.ask(old, "restart");
  const now = await comesBack(pc, old, "0.8.1");
  await pc.settled("0.8.1 should stay");
  await finished(1);
  assert.equal(other.runs(), true);
  assert.equal(fs.existsSync(path.join(kept, "v_0.8.0/Contents/MacOS/kuvo")), true, "it goes on with its files");
  // Closed since, it goes with the next one.
  await other.close();
  pc.offerMac("0.8.2");
  pc.look();
  await pc.on("0.8.2");
  await pc.ready("0.8.2");
  pc.ask(now, "restart");
  await comesBack(pc, now, "0.8.2");
  await pc.settled("0.8.2 should stay");
  await finished(2);
  assert.equal(fs.existsSync(kept), false);
  fs.chmodSync(pc.applications, 0o755);
});

test("a Mac's app that doesn't know any more where it is comes back all the same", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t);
  await pc.powerGoes();
  fs.rmSync(path.join(pc.appFolder, "where"));
  pc.ask(old, "restart");
  await comesBack(pc, old, "0.8.0");
});

test("a new version that crashes with no updater running gives way to the one before", { skip: restartSkip, timeout: 300000 }, async t => {
  const { pc, old } = await waits(t, { opens: "crashes" });
  await pc.powerGoes();
  pc.ask(old, "restart");
  await until(() => pc.at() === "0.8.0" && pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `0.8.0 should be back\n${pc.log()}`, 60000);
  assert.equal(pc.read("current"), "v_0.8.0");
});

// MARK: The other ways it's updated

test("nobody presses it: the Mac's app is the new version the next time it's opened", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  // (Kuvo never restarts by itself while it's open.)
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.equal(runs(old.pid), true);
  assert.equal(pc.at(), "0.8.0");
  pc.ask(old, "close");
  await pc.gone(old);
  await until(() => pc.at() === "0.8.1", () => `the updater should put 0.8.1 in place once the app is closed\n${pc.log()}`, 30000);
  const opened = await pc.open();
  assert.equal(opened.version, "0.8.1");
  await pc.settled("0.8.1 should stay");
});

test("quit with ⌘Q, its own program puts the new version in place where the updater can't", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  // (The updater stops, as macOS would stop it changing another's app.)
  await pc.powerGoes();
  pc.ask(old, "quit");
  await pc.gone(old);
  await until(() => pc.at() === "0.8.1", () => `the app's own program should put 0.8.1 in place\n${pc.log()}`, 30000);
  pc.start();
  await pc.on("0.8.1");
  assert.equal((await pc.open()).version, "0.8.1");
  await pc.settled("0.8.1 should stay");
});

// MARK: Going back

test("a new version that doesn't open on a Mac is put back, the one before opens, and it says so once", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.offerMac("0.8.1", "crashes");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.ready("0.8.1");
  pc.ask(old, "restart");
  await pc.gone(old);
  // It's opened, crashes, is opened once more, crashes: the one before is put back and opened.
  await until(() => pc.read("current") === "v_0.8.0" && pc.at() === "0.8.0" && pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `0.8.0 should be back and open\n${pc.log()}`, 120000);
  const back = await pc.app_(box);
  assert.equal(back.back?.version, "0.8.1");
  assert.match(back.said, /Kuvo 0\.8\.1 didn’t open, so you’re back on 0\.8\.0\./);
  // It isn't taken again; a newer one is.
  pc.offerMac("0.8.2");
  pc.look();
  await pc.on("0.8.2");
  await pc.ready("0.8.2");
});

test("a new version that opens and never says so is ended and put back", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.offerMac("0.8.1", "hangs");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  pc.ask(old, "restart");
  await pc.gone(old);
  await until(() => pc.at() === "0.8.0" && pc.read("current") === "v_0.8.0" && pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `0.8.0 should be back\n${pc.log()}`, 120000);
});

// MARK: What can go wrong

for (const step of ["unpacked", "in its place", "before the switch", "after the switch", "before it's put in place", "after it's put in place", "before it stays", "after it stays"]) {
  test(`the power goes ${step}: the Mac's app is whole, opens, and the update goes on`, { skip, timeout: 300000 }, async t => {
    // (The app's part begins well after the updater does, so the cut is in it, and never in the box's own trial.)
    const pc = await macComputer(t, { env: { KUVO_TEST_APP_SETTLES: "30000" } });
    pc.offerMac("0.8.1");
    write(path.join(pc.run, "test-app-cut"), step);
    pc.look();
    // Kuvo updates itself first, and the app only then: each waited for on its own (as on Windows and Linux).
    const updated = () => { try { const last = readJSON(path.join(pc.run, "update.json")).last; return last?.result === "updated" && last.to === "0.8.1"; } catch { return false; } };
    await until(updated, () => `Kuvo should update itself to 0.8.1 first\n${pc.log()}`, 120000);
    const late = ["before it stays", "after it stays"].includes(step);
    if (late) {
      await until(() => pc.at() === "0.8.1", () => `0.8.1 should be put in place\n${pc.log()}`, 90000);
      await pc.open();
    }
    await until(() => !fs.existsSync(path.join(pc.run, "test-app-cut")), () => `the updater should be cut short ${step}\n${pc.log()}`, 90000);
    await pc.powerGoes();
    // Whatever the step, what's there opens.
    assert.ok(["0.8.0", "0.8.1"].includes(pc.at()), pc.log());
    pc.start();
    await pc.on("0.8.1");
    await until(() => pc.at() === "0.8.1", () => `0.8.1 should be put in place after the power came back\n${pc.log()}`, 90000);
    if (!late) await pc.open();
    await pc.settled(`0.8.1 should stay after the power went ${step}`);
    assert.equal(pc.at(), "0.8.1");
  });
}

test("a Mac whose disk is full keeps its app as it is and says why, until there's room", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  write(path.join(pc.run, "test-app-free"), "1000");
  pc.offerMac("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await until(async () => /enough space/.test((await pc.app_(box))?.said ?? ""), () => `it should say there's no room\n${pc.log()}`, 60000);
  assert.deepEqual([pc.at(), pc.read("current"), pc.kept()], ["0.8.0", "v_0.8.0", []]);
  fs.rmSync(path.join(pc.run, "test-app-free"));
  write(path.join(pc.run, "keeper-check-now"), "");
  pc.look();
  await pc.ready("0.8.1");
});

test("a Mac app that was moved is updated where it is now", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.ask(old, "close");
  await pc.gone(old);
  // Moved to a folder of its own, and opened there.
  const moved = path.join(pc.applications, "Elsewhere", "Kuvo Test.app");
  fs.mkdirSync(path.dirname(moved), { recursive: true });
  fs.renameSync(pc.app, moved);
  pc.app = moved;
  const there = await pc.open(moved);
  assert.equal(pc.read("where"), moved);
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  pc.ask(there, "restart");
  await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open where the app is now\n${pc.log()}`, 60000);
  assert.equal(pc.at(), "0.8.1");
  await pc.settled("0.8.1 should stay");
});

const adminSkip = skip || (APPLICATIONS && !REAL_ADMIN) && "an Applications folder that isn't the test's own is never made read-only";

// The simulated password prompt outlasts the six-second opening deadline.
const passwordDelay = 9;
test("where only an administrator may change the Mac's app, Restart asks for one, and then it's as anywhere", { skip: adminSkip, timeout: REAL_ADMIN ? 900000 : 300000 + passwordDelay * 1000 }, async t => {
  const pc = await macComputer(t, { admin: true, passwordDelay });
  const old = await pc.open();
  if (!REAL_ADMIN) fs.chmodSync(pc.applications, 0o555);
  pc.offerMac("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.ready("0.8.1");
  await until(() => pc.read("updater.json")?.includes('"administrator":true'), () => `the updater should say an administrator is needed\n${pc.log()}`, 30000);
  // The app is closed: nothing is put in place without one.
  pc.ask(old, "close");
  await pc.gone(old);
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.equal(pc.at(), "0.8.0");
  const again = await pc.open();
  assert.equal((await pc.app_(box)).installed, "0.8.0");
  assert.equal(JSON.parse(pc.read("update.json")).seen, "0.8.0");
  pc.ask(again, "restart");
  if (!REAL_ADMIN) {
    await until(() => fs.existsSync(path.join(pc.made, "admin.log")) || pc.read("current") === "v_0.8.0", "the administrator should finish", 30000 + passwordDelay * 1000);
    assert.equal(pc.read("current"), "v_0.8.1", "waiting for permission isn't a failed opening");
  }
  await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open once an administrator let it\n${pc.log()}`, REAL_ADMIN ? 600000 : 90000);
  await pc.settled("0.8.1 should stay");
  assert.equal(pc.at(), "0.8.1");
  assert.equal((await pc.app_(box)).installed, pc.at());
  assert.equal(JSON.parse(pc.read("update.json")).seen, pc.at());
  await until(() => !fs.existsSync(path.join(pc.applications, ".kuvo-update")), () => `what the administrator kept should go\n${pc.log()}`, 30000);
  if (REAL_ADMIN) return;
  await until(() => fs.existsSync(path.join(pc.made, "admin.log")), "what was run as an administrator should end", 10000);
  assert.equal(fs.readFileSync(path.join(pc.made, "admin.log"), "utf8").trim().split("\n").length, 1, "asked once");
  assert.equal(fs.statSync(pc.applications).mode & 0o200, 0, "the folder is as it was");
  fs.chmodSync(pc.applications, 0o755);
});

test("where only an administrator may change the Mac's app, a version that doesn't open is put back as well", { skip: adminSkip, timeout: REAL_ADMIN ? 900000 : 300000 }, async t => {
  const pc = await macComputer(t, { admin: true });
  const old = await pc.open();
  if (!REAL_ADMIN) fs.chmodSync(pc.applications, 0o555);
  pc.offerMac("0.8.1", "crashes");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  pc.ask(old, "restart");
  await until(() => pc.read("current") === "v_0.8.0" && pc.at() === "0.8.0" && pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `0.8.0 should be back\n${pc.log()}`, REAL_ADMIN ? 600000 : 150000);
  await until(() => !fs.existsSync(path.join(pc.applications, ".kuvo-update")), () => `what the administrator kept should go\n${pc.log()}`, 30000);
  const box = await pc.on("0.8.1");
  await until(async () => (await pc.app_(box))?.back?.version === "0.8.1", "the app should report going back", 30000);
  const back = await pc.app_(box);
  assert.equal(back.installed, pc.at());
  assert.match(back.said, /Kuvo 0\.8\.1 didn’t open, so you’re back on 0\.8\.0\./);
  assert.equal(JSON.parse(pc.read("update.json")).seen, pc.at());
  if (!REAL_ADMIN) fs.chmodSync(pc.applications, 0o755);
});

test("an account that can replace a read-only Mac app updates it without an administrator", { skip: adminSkip, timeout: 300000 }, async t => {
  const pc = await macComputer(t, { shared: true });
  const old = await pc.open();
  // Read-only stands in for another account's bundle. Keep its descriptor through the swap.
  const original = fs.openSync(pc.app, "r");
  try {
    if (!REAL_ADMIN) fs.fchmodSync(original, 0o555);
    pc.offerMac("0.8.1");
    pc.look();
    await pc.on("0.8.1");
    await pc.ready("0.8.1");
    assert.equal(JSON.parse(pc.read("updater.json")).administrator, false);
    pc.ask(old, "restart");
    await until(() => pc.read("open")?.startsWith("0.8.1 "), () => `0.8.1 should open without a password\n${pc.log()}`, 60000);
    await pc.settled("0.8.1 should stay");
    assert.equal(pc.at(), "0.8.1");
    assert.ok(!fs.existsSync(path.join(pc.made, "admin.log")));
  } finally {
    if (!REAL_ADMIN) fs.fchmodSync(original, 0o755);
    fs.closeSync(original);
  }
});

test("a failed update of a read-only app restores the original bundle without a password", { skip: skip || Boolean(APPLICATIONS), timeout: 300000 }, async t => {
  const pc = await macComputer(t, { shared: true });
  const old = await pc.open();
  const original = fs.openSync(pc.app, "r");
  try {
    fs.fchmodSync(original, 0o555);
    pc.offerMac("0.8.1", "crashes");
    pc.look();
    const box = await pc.on("0.8.1");
    await pc.ready("0.8.1");
    pc.ask(old, "restart");
    await until(() => pc.read("open")?.startsWith("0.8.0 ") && pc.opened().pid !== old.pid, () => `the original app should reopen\n${pc.log()}`, 120000);
    assert.equal(fs.statSync(pc.app).ino, fs.fstatSync(original).ino);
    assert.equal(fs.statSync(pc.app).mode & 0o777, 0o555);
    assert.ok(!fs.existsSync(path.join(pc.made, "admin.log")));
    await until(async () => (await pc.app_(box))?.back?.version === "0.8.1", "the app should report going back", 30000);
    assert.equal((await pc.app_(box)).installed, "0.8.0");
  } finally {
    fs.fchmodSync(original, 0o755);
    fs.closeSync(original);
  }
});

test("a new version not signed as the app is, or for a newer macOS, isn't used", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  await pc.open();
  pc.offerMac("0.8.1", "future");
  pc.look();
  const box = await pc.on("0.8.1");
  await until(async () => /needs macOS 99\.0/.test((await pc.app_(box))?.said ?? ""), () => `it should say why\n${pc.log()}`, 60000);
  assert.deepEqual([pc.at(), pc.read("current"), pc.kept()], ["0.8.0", "v_0.8.0", []]);
  // One whose ID is another app's: not Kuvo.
  const other = { ...pc, id: "com.example.other" };
  const from = bundle(other, "0.8.2");
  const zip = path.join(pc.made, "other.zip");
  execFileSync("/usr/bin/ditto", ["-c", "-k", "--keepParent", from, zip]);
  const bytes = fs.readFileSync(zip);
  pc.feed.files.set("/app-0.8.2.zip", bytes);
  pc.offer("0.8.2", { apps: { url: `${pc.feed.url}/app-0.8.2.zip`, sha256: digest(bytes), size: bytes.length, unpacked: 10_000_000 } });
  pc.look();
  const newer = await pc.on("0.8.2");
  await until(async () => /isn’t signed as Kuvo is|isn’t packed/.test((await pc.app_(newer))?.said ?? ""), () => `it should say why\n${pc.log()}`, 60000);
  assert.equal(pc.at(), "0.8.0");
});

// MARK: From Sparkle

test("an app that still updates with Sparkle is left to it; once it opens with the updater, the updater takes over", { skip, timeout: 300000 }, async t => {
  // An app from before the updater: it says nothing of where it is.
  const pc = await macComputer(t, { version: null });
  pc.put("0.8.0");
  fs.writeFileSync(path.join(pc.app, "Contents/Resources/test-app-folder"), path.join(pc.made, "nowhere"));
  sign(pc.app);
  execFileSync("/usr/bin/open", [pc.app]);
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.deepEqual([pc.at(), pc.kept()], ["0.8.0", []], "nothing is done to an app the updater doesn't know");
  const nowhere = path.join(pc.made, "nowhere", "open");
  await until(() => fs.existsSync(nowhere), "the app from before should open", 30000);
  const before = { pid: Number(fs.readFileSync(nowhere, "utf8").split(" ")[1]) };
  pc.seen.add(before.pid);
  process.kill(before.pid, "SIGKILL");
  await pc.gone(before);
  // Sparkle puts the first version with the updater there, and it opens with Sparkle still.
  pc.put("0.8.1");
  write(path.join(pc.appFolder, "sparkle"), "");
  const first = await pc.open();
  pc.offerMac("0.8.2");
  pc.look();
  await pc.on("0.8.2");
  pc.ask(first, "close");
  await pc.gone(first);
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.deepEqual([pc.at(), pc.kept()], ["0.8.1", []], "where Sparkle may install as the app quits, nothing is put there");
  // It opens with the updater: the updater takes it from there.
  fs.rmSync(path.join(pc.appFolder, "sparkle"));
  const second = await pc.open();
  await pc.ready("0.8.2");
  pc.ask(second, "restart");
  await until(() => pc.read("open")?.startsWith("0.8.2 "), () => `0.8.2 should open\n${pc.log()}`, 60000);
  await pc.settled("0.8.2 should stay");
});

test("a version put there by another (Sparkle, a person) is what opens, and is never swapped over", { skip, timeout: 300000 }, async t => {
  const pc = await macComputer(t);
  const old = await pc.open();
  pc.offerMac("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.ready("0.8.1");
  pc.ask(old, "close");
  await pc.gone(old);
  await until(() => pc.at() === "0.8.1", () => `0.8.1 should be put in place\n${pc.log()}`, 30000);
  // A newer one is put there by hand.
  pc.put("0.8.3");
  const opened = await pc.open();
  assert.equal(opened.version, "0.8.3");
  await until(() => pc.read("current") === "v_0.8.3" && !pc.read("previous"), () => `0.8.3 should be taken as what opens\n${pc.log()}`, 30000);
  assert.equal(pc.at(), "0.8.3");
  assert.ok(request);
});

test("a refused shared exchange leaves the old app in place and hands updates back to Sparkle", { skip: skip || Boolean(APPLICATIONS), timeout: 300000 }, async t => {
  const pc = await macComputer(t, { shared: true });
  const old = await pc.open();
  fs.chmodSync(pc.app, 0o555);
  try {
    pc.offerMac("0.8.1");
    pc.look();
    const box = await pc.on("0.8.1");
    await pc.ready("0.8.1");
    // The original no longer passes verification, so it couldn't serve as rollback.
    write(path.join(pc.app, "Contents/Resources/extra"), "unexpected resource");
    pc.ask(old, "restart");
    await until(() => pc.read("updater.json")?.includes('"updates":false'), "Sparkle should take over after the helper fails", 20000);
    await until(async () => /account/.test((await pc.app_(box))?.said ?? ""), "the app should explain how to update", 30000);
    assert.equal(pc.at(), "0.8.0");
    assert.equal((await pc.app_(box)).installed, pc.at());
    assert.ok(!fs.existsSync(path.join(pc.made, "admin.log")));
  } finally {
    fs.chmodSync(pc.app, 0o755);
  }
});

test("a missing shared backup never confirms a version that didn't open", { skip: skip || Boolean(APPLICATIONS), timeout: 300000 }, async t => {
  const pc = await macComputer(t, { shared: true });
  const old = await pc.open();
  const original = fs.openSync(pc.app, "r");
  try {
    fs.fchmodSync(original, 0o555);
    pc.offerMac("0.8.1", "hangs");
    pc.look();
    const box = await pc.on("0.8.1");
    await pc.ready("0.8.1");
    pc.ask(old, "close");
    await until(() => pc.at() === "0.8.1", "the shared exchange should finish", 45000);
    const hidden = fs.readdirSync(pc.applications).find(name => name.startsWith(".kuvo-") && fs.statSync(path.join(pc.applications, name)).ino === fs.fstatSync(original).ino);
    const kept = path.join(pc.applications, hidden);
    fs.renameSync(kept, kept + ".away");
    await pc.open(pc.app, { says: false });
    await until(async () => (await pc.app_(box))?.said || !pc.read("previous"), "the failure should be reported", 30000);
    assert.equal(JSON.parse(pc.read("update.json")).seen, "0.8.0");
    assert.match((await pc.app_(box)).said, /restore/);
    fs.renameSync(kept + ".away", kept);
    write(path.join(pc.appFolder, "where"), pc.app + "\n");
    await until(() => pc.at() === "0.8.0", "the previous bundle should be restored once available", 30000);
  } finally {
    fs.fchmodSync(original, 0o755);
    fs.closeSync(original);
  }
});
