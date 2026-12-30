// A computer that has the installed app of Windows or Linux, and the releases it's offered: for
// app-updates.test.mjs, whose app is a stand-in, and app-updates-real.test.mjs, whose app is a built one.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { gzipSync } from "node:zlib";

import { boxBinary, boxCommand, launch, readJSON, request, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { sandboxService } from "./rental-disk.mjs";
import { claudeEnvironment, stopFixtureHolders, stopPids } from "./claude.mjs";
import { digest, encode, envelope, keypair, releaseProgram, target } from "./install-media.mjs";

export const windows = process.platform === "win32";
export const exe = windows ? ".exe" : "";
export const program = `kuvo${exe}`, carriedLauncher = `launcher${exe}`;
const engine = "2.2.6";
const root = new URL("../../", import.meta.url);

// Worker records can outlive their processes. A power cut may signal only a
// process from this disposable installation, never a later owner of its PID.
export function fixtureProcess(home, env, { pid, startIdentity }) {
  if (!Number.isInteger(pid) || pid <= 1) return false;
  let command, started;
  if (windows) {
    const answer = execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", `
$one = Get-Process -Id ${pid} -ErrorAction SilentlyContinue
if ($one -and !$one.HasExited) {
  @{command=$one.Path; started=$one.StartTime.ToFileTimeUtc().ToString()} | ConvertTo-Json -Compress
}`], { encoding: "utf8" }).trim();
    if (!answer) return false;
    ({ command, started } = JSON.parse(answer));
  } else if (process.platform === "linux") {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
      if (["Z", "X", "x"].includes(fields[0])) return false;
      started = `${fs.readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim()}:${fields[19]}`;
      command = fs.readlinkSync(`/proc/${pid}/exe`);
    } catch (error) {
      if (["ENOENT", "ESRCH"].includes(error.code)) return false;
      throw error;
    }
  } else {
    let answer;
    try {
      answer = execFileSync("/bin/ps", ["-E", "-ww", "-p", String(pid), "-o", "stat=,lstart=,command="], {
        encoding: "utf8", env: { ...process.env, TZ: "UTC", LC_ALL: "C" },
      });
    } catch (error) {
      if (error.status === 1 && !error.stdout?.trim()) return false;
      throw error;
    }
    const found = answer.match(/^\s*(\S+)\s+(\w{3} \w{3}\s+\d{1,2} \d{2}:\d{2}:\d{2} \d{4})\s+(.*)$/m);
    assert.ok(found, `Could not read the recorded process ${pid}`);
    if (found[1].startsWith("Z")) return false;
    // ps on the Mac gives seconds rather than the stored microseconds. Also
    // require the executable's full disposable-home prefix below.
    started = String(Date.parse(found[2] + " UTC") / 1000);
    if (startIdentity) startIdentity = startIdentity.split(":")[0];
    command = found[3];
  }
  if (startIdentity && started !== startIdentity) return false;
  const normal = value => windows ? value.toLowerCase() : value;
  const homes = [home, fs.realpathSync(home)];
  if (typeof command === "string" && homes.some(folder => normal(command).startsWith(normal(folder + path.sep)))) return true;
  // A process started from the build's executable can also belong to this
  // computer, but only with both its unique test scope and this exact home.
  const scope = env.KUVO_TEST_HOME_PROCESS_SCOPE;
  if (!scope || windows) return false;
  let has;
  if (process.platform === "linux") {
    try {
      const values = fs.readFileSync(`/proc/${pid}/environ`, "utf8").split("\0");
      has = value => values.includes(value);
    } catch (error) {
      if (["ENOENT", "ESRCH", "EACCES", "EPERM"].includes(error.code)) return false;
      throw error;
    }
  } else {
    has = value => command.includes(` ${value} `) || command.endsWith(` ${value}`);
  }
  return has(`KUVO_TEST_HOME_PROCESS_SCOPE=${scope}`) && homes.some(folder => has(`KUVO_HOME=${folder}`));
}

// MARK: What a release is

/** An archive of `files` ({name: bytes}), each a plain file, as a release's are. */
export function tar(files, level = 1) {
  const blocks = [];
  for (const [name, bytes] of Object.entries(files)) {
    const header = Buffer.alloc(512);
    header.write(name, 0);
    header.write("0000755\0" + "0000000\0" + "0000000\0" + bytes.length.toString(8).padStart(11, "0") + "\0" + "00000000000\0" + "        " + "0", 100);
    header.write("ustar\0" + "00", 257);
    header.write([...header].reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0") + "\0 ", 148);
    blocks.push(header, bytes, Buffer.alloc((512 - bytes.length % 512) % 512));
  }
  return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]), { level });
}

const packs = new Map();
/** The starter, as it's called in an installation. */
export const starter = windows ? "Kuvo.exe" : "kuvo-starter";
// (Read once: a build meanwhile would make it another program.)
const programs = new Map();
const built = file => programs.get(file) ?? programs.set(file, fs.readFileSync(file)).get(file);
const beside = name => built(path.join(path.dirname(boxBinary().file), name + exe));
/** The updater and the starter of `version`, each its own. `updater`: it works, `crashes`, or is `blind`
 *  (it runs, and can't read the feed). */
export const updaterFiles = (version, updater) => ({
  [`bin/kuvo-keeper${exe}`]: updater === "works" ? Buffer.concat([built(process.env.KUVO_CONFORMANCE_KEEPER_BIN), Buffer.from(`\n${version}\n`)]) : Buffer.concat([beside("kuvo-updater-stand-in"), Buffer.from(`\nstand-in ${updater}\n`)]),
  [`bin/kuvo-starter${exe}`]: Buffer.concat([beside("kuvo-starter"), Buffer.from(`\n${version}\n`)]),
});

/** The box's pack of `version`: the box under test (or `binary`), named as that release; with an updater of
 *  its own where `updater` says how it is. `broken`: the box in it crashes, once it's switched to.
 *  `small`: packed tighter, which takes longer, for a Kuvo before 0.8.0-beta.105: it takes 100 MB at most, and a
 *  debug box is over that otherwise. */
export function boxPack(version, binary = boxBinary(), { updater, broken = false, small = false } = {}) {
  if (!packs.has(version) || packs.get(version).binary !== binary.file || updater && (packs.get(version).updater !== updater || packs.get(version).broken !== broken) || small && !packs.get(version).small) {
    const files = { [`bin/kuvo-box${exe}`]: broken ? Buffer.concat([beside("kuvo-updater-stand-in"), Buffer.from("\nstand-in crashes\n")]) : fs.readFileSync(releaseProgram(binary)), "bin/box-version": Buffer.from(version + "\n"),
      ...Object.fromEntries(Object.entries(windowsRuntimeFiles(binary)).map(([name, bytes]) => [name.startsWith("bin/") ? name : `bin/${name}`, Buffer.from(bytes)])), ...(updater ? updaterFiles(version, updater) : {}) };
    const record = encode({ kuvo: "box/1", version, launch: "rust", engine, files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) });
    packs.set(version, { binary: binary.file, updater, broken, small, files: { "box.json": record, ...files }, bytes: tar({ "box.json": record, ...files }, small ? 6 : 1) });
  }
  return packs.get(version);
}

/** The app's files in `version`, which opens as `opens` says (`stays`, `crashes`, `lies`, `fails`). Built
 *  ones are taken from KUVO_CONFORMANCE_APPS/<version>, where that version's are there. */
export function appFiles(version, opens = "stays") {
  const built = process.env.KUVO_CONFORMANCE_APPS && path.join(process.env.KUVO_CONFORMANCE_APPS, version);
  if (built && fs.existsSync(built)) return Object.fromEntries(fs.readdirSync(built).map(name => [name, fs.readFileSync(path.join(built, name))]));
  const standIn = process.env.KUVO_CONFORMANCE_APP_BIN;
  assert.ok(standIn, "Set KUVO_CONFORMANCE_APP_BIN to the built kuvo-app-stand-in.");
  return {
    [program]: Buffer.concat([fs.readFileSync(standIn), Buffer.from(`\nstand-in ${version} ${opens}\n`)]),
    [carriedLauncher]: windows ? Buffer.from(`launcher ${version}`) : Buffer.concat([fs.readFileSync(new URL("box/crates/kuvo_installed_app/src/linux/launcher.sh", root)), Buffer.from(`# ${version}\n`)]),
    ...(windows ? {} : { "kuvo.png": Buffer.from("a picture"), "kuvo-install": fs.readFileSync(new URL("box/resources/install/kuvo-install", root)) }),
  };
}

/** GitHub's stand-in: what it's told to have, what it was asked for, and how it misbehaves. */
export async function releases(t) {
  const files = new Map(), asked = [];
  const faults = new Map();
  const server = createServer(async (req, res) => {
    const bytes = files.get(req.url);
    asked.push({ url: req.url, range: req.headers.range });
    // (`until`: what it answers with, it does once that's settled.)
    await faults.get(req.url)?.until;
    if (!bytes) return res.writeHead(404).end();
    const from = Number(/^bytes=(\d+)-$/.exec(req.headers.range ?? "")?.[1] ?? 0);
    const fault = faults.get(req.url);
    if (fault?.status) return res.writeHead(fault.status).end();
    if (fault?.page) return res.writeHead(200, { "content-type": "text/html" }).end(fault.page);
    const sent = bytes.subarray(from);
    res.writeHead(from ? 206 : 200, { "content-length": sent.length, ...(from ? { "content-range": `bytes ${from}-${bytes.length - 1}/${bytes.length}` } : {}) });
    if (fault?.cutAfter !== undefined) {
      // (Once, or as many times as `cuts` says.)
      if (!(--fault.cuts > 0)) faults.delete(req.url);
      return res.write(sent.subarray(0, fault.cutAfter), () => res.socket.destroySoon());
    }
    if (fault?.holdAfter !== undefined) {
      // (Until `until`, where the rest is to come.)
      fault.until?.then(() => res.end(sent.subarray(fault.holdAfter)));
      return res.write(sent.subarray(0, fault.holdAfter));
    }
    res.end(sent);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.closeAllConnections(); server.close(); });
  const url = `http://127.0.0.1:${server.address().port}`;
  return { url, files, asked, faults, times: name => asked.filter(one => one.url === name).length };
}

// MARK: A computer with the app

/** A computer whose Kuvo runs `version` with its own keeper, and has the app of `version` installed. `starts`: its
 *  updater is run by the starter, as on Windows (which `runs` does, as `launch` would); `rescues`: it has a rescue job's program, as elsewhere,
 *  and `first` has the updates before the keeper starts: the "rescue" program, or the "version"'s own. `env`: more
 *  of its environment, or what gives it for the feed. */
export async function computer(t, { version = "0.8.0", app: installed = version, agents = false, binary = boxBinary(), starts = false, runs = launch, rescues = false, first, rental = false, deferStart = false, env: more = {} } = {}) {
  // (Before the bench's own, which takes the folder away: on Windows nothing in it may be open by then.)
  let ends = () => {};
  t.after(() => ends());
  const { computer: make, relay } = await bench(t);
  const here = await make("App updates");
  const service = rental && await sandboxService(t, here);
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  const folder = path.join(here.env.HOME, "Programs", "Kuvo");
  const key = keypair(), feed = await releases(t);
  const own = boxPack(version, binary), hash = digest(own.bytes);
  const pack = of => {
    const { bytes } = boxPack(of, of === version ? binary : undefined);
    return { url: `${feed.url}/box-${of}.tar.gz`, sha256: digest(bytes), size: bytes.length };
  };
  const signed = (version, apps, switchAt = new Date(0).toISOString()) => encode(envelope({ kuvo: "box/1", version, engine, spreads: true, launch: "rust", switchAt,
    pack: pack(version), packs: { [target]: pack(version) }, ...(apps ? { apps: { [target]: apps } } : {}) }, key));
  // The release it runs, as its keeper left it.
  const release = `versions/${version}-${hash.slice(0, 12)}`;
  for (const [name, bytes] of Object.entries(own.files)) write(path.join(home, release, name), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(home, release, "bin/opencode-plugins"), { recursive: true });
  write(path.join(home, release, "pack"), own.bytes);
  write(path.join(home, release, "boxes.json"), signed(version));
  write(path.join(home, "active-release"), `${release}/bin\n`);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const app = {
    folder,
    versions: () => fs.existsSync(path.join(folder, "versions")) ? fs.readdirSync(path.join(folder, "versions")).sort() : [],
    current: () => fs.existsSync(path.join(folder, "current")) ? fs.readFileSync(path.join(folder, "current"), "utf8").trim() : undefined,
    previous: () => fs.existsSync(path.join(folder, "previous")) ? fs.readFileSync(path.join(folder, "previous"), "utf8").trim() : undefined,
    launcher: () => fs.readFileSync(path.join(folder, windows ? "Kuvo.exe" : "kuvo")),
    journal: () => fs.existsSync(path.join(folder, "update.json")) ? readJSON(path.join(folder, "update.json")) : {},
    /** As a setup puts a version there. */
    put(version, opens) {
      const files = appFiles(version, opens);
      for (const [name, bytes] of Object.entries(files)) write(path.join(folder, "versions", `v_${version}`, name), bytes, { mode: 0o700 });
      write(path.join(folder, windows ? "Kuvo.exe" : "kuvo"), files[carriedLauncher], { mode: 0o700 });
      if (!windows) write(path.join(folder, ".kuvo-desktop-install"), path.join(here.env.HOME, ".local/share"));
      fs.rmSync(path.join(folder, "previous"), { force: true });
      write(path.join(folder, "current"), `v_${version}\n`);
    },
  };
  if (installed) app.put(installed);
  if (starts) {
    // (As a setup leaves it: the updater it came with, and the starter each of the two tasks runs.)
    for (const [name, bytes] of [["kuvo-box" + exe, own.files[`bin/kuvo-box${exe}`]], ...Object.entries(windowsRuntimeFiles(binary)).map(([name, bytes]) => [path.basename(name), bytes])]) write(path.join(home, "bin", name), bytes, { mode: 0o700 });
    const itsOwn = path.join(path.dirname(binary.file), "kuvo-starter" + exe);
    for (const folder of ["bin", "rescue"]) write(path.join(home, folder, starter), fs.existsSync(itsOwn) ? fs.readFileSync(itsOwn) : beside("kuvo-starter"), { mode: 0o700 });
    write(path.join(home, "box.json"), own.files["box.json"]);
  }
  if (rescues) {
    write(path.join(home, "rescue/kuvo-box"), own.files["bin/kuvo-box"], { mode: 0o700 });
    write(path.join(run, "rescue-installed"), "");
  }
  const env = { ...(agents ? claudeEnvironment(binary, home, here.env, { turns: true }) : here.env), KUVO_SANDBOX: "off",
    KUVO_TEST_RELEASE_FEED: `${feed.url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_APP_FOLDER: folder,
    KUVO_TEST_APP_PROVES: "4000", KUVO_TEST_APP_RETRIES: "600000", KUVO_TEST_APP_SETTLES: "0", KUVO_TEST_UPDATER_STAYS: "1000", ...service, ...(typeof more === "function" ? more(feed) : more), HOME: here.env.HOME, KUVO_HOME: home };
  let keeper, itsFirst, closing = false;
  const keepers = new Set(), residents = new Set(), opened = [], logs = [];
  // (A test starts it as the sign-in task does, or the rescue task.)
  const start = (folder = "bin", ...args) => {
    assert.equal(closing, false, "The test computer has stopped.");
    keeper = starts ? runs(path.join(home, folder, starter), args, { ...env, KUVO_TEST_STARTER: "1", KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url }, home) : boxCommand(binary, home, env, relay, ["keep"], {}, "pipe");
    keepers.add(keeper);
    return keeper;
  };
  const updaterRecord = () => { try { return readJSON(path.join(run, rescues && fs.existsSync(path.join(run, "keeper-updater-owner")) ? "keeper-updater-owner" : "keeper-owner")); } catch { return undefined; } };
  const updater = () => updaterRecord()?.pid;
  const log = () => [...logs, keeper?.log(), JSON.stringify(app.journal()), app.versions().join(" "), ...["update.json", "serve.json", "previous", "fleet-ready.json", "fleet-cannot.json", "keeper-updater-owner", "keeper-owner", ".keeper-updater.lock.owner.json", "keeper.log", "keeper-updates.log"].map(name => {
    const file = path.join(run, name);
    return fs.existsSync(file) ? `${name}: ${fs.readFileSync(file, "utf8").slice(-3000)}` : "";
  }), ...(windows ? [] : execFileSync("ps", ["-axo", "pid,ppid,lstart,args"], { encoding: "utf8" }).split("\n").filter(line => line.includes(home) || line.includes("keep")))].join("\n");
  const on = async version => until(async () => {
    try {
      const record = readJSON(path.join(run, "serve.json"));
      const said = await request(record, "GET", "kuvo/update");
      if (said.status !== 200 || said.json.version !== version || fs.existsSync(path.join(run, "previous"))) return false;
      residents.add(record.pid);
      return record;
    } catch { return false; }
  }, () => `Kuvo ${version} should run and be confirmed\n${log()}`, 120000, 50);
  /** The power goes: everything of Kuvo's is gone at once. The app's own windows stay, as a test's. */
  const powerGoes = async () => {
    // During a switch the old resident can have withdrawn its address before
    // the new one publishes it. The keeper's worker record covers startup too.
    const recorded = name => {
      try { return readJSON(path.join(run, name)); }
      catch (error) { if (error.code !== "ENOENT") throw error; }
    };
    const liveKeepers = [...keepers].filter(each => each.child.pid
      && each.child.exitCode === null && each.child.signalCode === null);
    const recordedProcesses = [updaterRecord(), recorded("keeper-resident.json")?.identity, recorded("serve.json")].filter(Boolean);
    const stopped = new Set(liveKeepers.map(each => each.child.pid));
    for (const each of liveKeepers) each.child.kill("SIGKILL");
    for (const identity of recordedProcesses) {
      if (stopped.has(identity.pid) || !fixtureProcess(home, env, identity)) continue;
      try { process.kill(identity.pid, "SIGKILL"); } catch (error) { if (error.code !== "ESRCH") throw error; }
      stopped.add(identity.pid);
    }
    await Promise.all(liveKeepers.map(each => each.exited));
    if (process.platform === "darwin") {
      // SIGKILL is asynchronous. The keeper can exit before its resident and
      // updater. Simulate power returning only once those processes are gone.
      const gone = pid => {
        try { process.kill(pid, 0); return false; }
        catch (error) { if (error.code === "ESRCH") return true; throw error; }
      };
      await until(() => [...stopped].every(gone), "the test computer should be off before it restarts", 20000, 50);
    }
    logs.push(keeper.log());
  };
  /** Opens the app as its launcher does; it's read from the same files. */
  const open = (which = app.current()) => {
    const program_ = path.join(folder, "versions", which, program);
    const child = spawn(program_, [], { stdio: ["pipe", "pipe", "inherit"], env: here.env });
    const exited = once(child, "exit");
    const one = { pid: child.pid, version: which.slice(2), exited, ended: () => child.exitCode !== null || child.signalCode !== null,
      began: () => once(child.stdout, "data"), close: async () => { child.stdin.end(); await exited; } };
    opened.push(child);
    return one;
  };
  /** The app says that it's open, as it does itself: in its own folder, to the updater. */
  const say = one => write(path.join(folder, "open"), `${one.version} ${one.pid}\n`);
  /** The same from an app from before that, which told its box. */
  const tell = async (record, one) => request(record, "POST", "kuvo/box/app", { version: one.version, process: one.pid }, { "x-kuvo-from": "app" });
  const offer = (version, { opens, files = appFiles(version, opens), bytes = tar(files), apps, switchAt, updater, broken } = {}) => {
    const small = binary.file !== boxBinary().file;
    if (updater || small) boxPack(version, undefined, { updater, broken, small });
    const unpacked = Object.values(files).reduce((sum, file) => sum + file.length, 0);
    feed.files.set(`/box-${version}.tar.gz`, boxPack(version).bytes);
    feed.files.set(`/app-${version}.tar.gz`, bytes);
    feed.files.set("/boxes.json", signed(version, apps === undefined ? { url: `${feed.url}/app-${version}.tar.gz`, sha256: digest(bytes), size: bytes.length, unpacked } : apps, switchAt));
  };
  const look = () => write(path.join(run, "keeper-check-now"), "");
  ends = async () => {
    closing = true; // Stop the fixture's recurring tasks before removing their stop marker.
    write(path.join(run, "off"), "");
    for (const child of opened) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      child.kill("SIGKILL");
      await once(child, "exit");
    }
    await Promise.all([...keepers].map(each => each.stop()));
    await itsFirst?.stop();
    const remaining = [...residents].map(pid => ({ pid }));
    const currentUpdater = (starts || rescues) && updaterRecord();
    if (currentUpdater) remaining.push(currentUpdater);
    // Confirm each recorded owner again immediately before signalling it. A
    // prior generation's numeric PID may now be an unrelated process.
    await Promise.all(remaining.map(record => fixtureProcess(home, env, record) ? stopPids([record.pid]) : undefined));
    await stopFixtureHolders(home);
  };
  if (first) {
    itsFirst = boxCommand({ file: first === "rescue" ? path.join(home, "rescue/kuvo-box") : path.join(home, release, "bin/kuvo-box") }, home, env, relay, ["keep", "updates"], {}, "pipe");
    await until(() => updater() === itsFirst.child.pid, () => `it has the updates\n${itsFirst.log()}`, 30000);
  }
  if (!deferStart) {
    start();
    await on(version);
  }
  return { home, first: itsFirst, run, env, app, feed, offer, look, on, open, say, tell, updater, start, powerGoes, log, signed, relay, closing: () => closing,
    app_: async record => (await request(record, "GET", "kuvo/box/app")).json?.update,
    becomes: (version, why = "") => until(() => app.current() === `v_${version}`, () => `the app should open as ${version} ${why}\n${log()}`, 60000) };
}

export const settled = (pc, why) => until(() => !pc.app.previous() && !pc.app.journal().trial, () => `${why}\n${pc.log()}`, 30000);

