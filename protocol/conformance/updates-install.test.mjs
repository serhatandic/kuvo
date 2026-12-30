import { releasedFixture, releasedPack } from "./released-pack.mjs";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createPrivateKey, createPublicKey } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { boxBinary, isolatedEnv, launch, localRelay, queueReady, readJSON, request, scratch, startBox, typescriptRuntime, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { headers, holderRecords, result, seedSession, settingsEngine, startClaudeBridge, stopFixtureHolders } from "./claude.mjs";
import { agentsOn } from "./acp.mjs";
import { digest, encode, engineFeed, envelope as signEnvelope, keypair, linuxInstallMedia, releaseProgram, target } from "./install-media.mjs";
import { onWsl, windowsSide, wslSession } from "./wsl-side.mjs";
import { envelope, keeperTrialMs, keeperTools, privateWindowsHome, box } from "./updates-fixture.mjs";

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
  const asset = mac ? "Kuvo.dmg" : windows ? `KuvoSetup-${process.arch}.exe` : undefined;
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
      { label: "Download Kuvo 0.8.0", url: "https://github.com/serhatandic/kuvo/releases/download/v0.8.0/Kuvo.dmg" }],
    [1, "app-07", "refused", "This Mac already has your Kuvo sessions and settings. Move them to their new folder instead.", undefined],
  ]);
  // (That's where scripts/release.sh publishes a release's disk image, and its appcast names it.)
  const script = fs.readFileSync(new URL("../../scripts/release.sh", import.meta.url), "utf8");
  assert.match(script, /^GITHUB=https:\/\/github\.com\/serhatandic\/kuvo\/releases$/m);
  assert.match(script, /"\$ADDRESS\/download\/v\$VERSION\/Kuvo\.dmg"/);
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
      message: "This Mac already has your Kuvo sessions and settings. Move them to their new folder instead.",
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
      message: "Your sessions on this Mac were moved back. You can move them to Kuvo again when you’re ready.",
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

/** Chooses in the Settings of an app from before: this Mac may sleep, and agents ask first. */
function chooseInApp(app) {
  const preferences = path.join(app.home, "Library/Preferences", path.basename(app.S) + ".plist");
  if (!fs.existsSync(preferences)) {
    fs.mkdirSync(path.dirname(preferences), { recursive: true });
    assert.equal(spawnSync("/usr/bin/plutil", ["-create", "binary1", preferences], { timeout: 10000 }).status, 0);
  }
  for (const [name, kind, value] of [["keepsAwake", "-bool", "NO"], ["toolApproval", "-string", "askFirst"]]) {
    const changed = ["-replace", "-insert"].some(verb => spawnSync("/usr/bin/plutil", [verb, name, kind, value, preferences], { timeout: 10000 }).status === 0);
    assert.ok(changed, name + " couldn't be chosen");
  }
}

/** What `chooseInApp` chose, as a computer has it. */
async function chosenOn(record) {
  const [work, approval] = [(await request(record, "GET", "kuvo/work/settings", undefined, headers)).json, (await request(record, "GET", "kuvo/approval", undefined, headers)).json];
  return [work?.keepsAwake, approval?.default, approval?.fullAccess];
}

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
    chooseInApp(app);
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
    // (A debug build comes close to the 100 MB the bridge takes.)
    const native = gzipSync(fs.readFileSync(archive)), hash = digest(native);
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

    // Repair replaces the destination home. Sign in the stand-in on the
    // installed bridge so its profile is there when the companion starts.
    const agents = agentsOn(home, env);
    Object.assign(env, agents.env, { PATH: tools + ":" + agents.env.PATH, KUVO_SANDBOX: "off" });
    keeperTools(tools, env);

    // The OS's launcher is stood in, not the release updater. It starts the
    // installed keeper and replaces its foreground service whenever the
    // keeper selects another release, with no user/app update request.
    const shell = path.join(home, "bin/kuvo-start");
    const previous = path.join(run, "previous");
    const selected = () => fs.readFileSync(path.join(home, "bin/box-version"), "utf8").trim() === version;
    const judge = launch("/bin/sh", [shell, "keep"], { ...env, KUVO_HOME: home }, home);
    let running, restarting, restartError, stopped = false, agentBridge, settings;
    const startService = () => {
      if (stopped) return;
      const child = running = launch("/bin/sh", [shell, "serve"], { ...env, KUVO_HOME: home }, home);
      child.child.stdin.write(encode({ password: "test-helper", renews: true }) + "\n");
      restarting = child.exited.then(async () => {
        if (stopped || !publish) return;
        await until(() => stopped || selected(),
          "the keeper selects the new release before the Helper restarts it", 120000);
        if (stopped) return;
        // The bridge has exited and Rust hasn't started. Selection alone must not end the trial.
        const saved = fs.readFileSync(previous, "utf8").trim();
        assert.equal(fs.readFileSync(path.join(home, saved, "box-version"), "utf8").trim(), bridge.manifest.version);
        startService();
      }).catch(error => { restartError ??= error; });
    };
    const log = () => judge.log() + ["serve.log", "update.json", "fleet-cannot.json", "fleet-ready.json", "update-start.log", "update-cannot-reason"]
      .map(name => { const file = path.join(run, name); return fs.existsSync(file) ? "\n" + name + ": " + fs.readFileSync(file, "utf8").slice(-5000) : ""; }).join("");
    const bridgeReady = () => until(async () => {
      try {
        const record = readJSON(path.join(run, "serve.json"));
        if (record.pid !== running.child.pid) return false;
        return (await request(record, "GET", "kuvo/info", undefined, {}, 1500)).status === 200 && record;
      } catch { return false; }
    }, log, 120000);
    try {
      startService();
      const old = await bridgeReady();
      const oldSetup = (await request(old, "GET", "kuvo/setup")).json;
      const added = await request(old, "POST", "kuvo/work-queue/items", { title: "Repaired work", operation: "repaired-work" }, headers);
      assert.equal(added.status, 200, added.text);
      const item = added.json.item.id;
      const route = "kuvo/work-queue/items/" + item;
      const onBridge = await request(old, "GET", route, undefined, headers);
      assert.equal(onBridge.status, 200, onBridge.text);
      assert.equal(onBridge.json.item.title, "Repaired work");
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
      assert.deepEqual(await chosenOn(old), [false, "askFirst", false]);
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
      const waits = { id: "msg_bridgeWaits", text: "Waits through the update", files: [{ name: "note.txt", uri: "data:text/plain;base64,aGVsbG8=" }] };
      const waiting = async record => (await request(record, "GET", `kuvo/sessions/${pausedSession}/queue`, undefined, headers)).json;
      const stop = await request(old, "POST", `kuvo/sessions/${pausedSession}/stop`, {}, headers);
      assert.equal(stop.status, 200, stop.text);
      const sent = await request(old, "POST", `kuvo/sessions/${pausedSession}/send`, { ...waits, words: waits.text, delivery: "queue" }, headers);
      assert.equal(sent.status, 200, sent.text);
      const waitedThere = await waiting(old);
      assert.deepEqual([waitedThere.paused, waitedThere.waiting?.map(row => [row.id, row.text])], [true, [[waits.id, waits.text]]], JSON.stringify(waitedThere));
      assert.ok(fs.existsSync(path.join(run, "queues.json")) && fs.existsSync(path.join(run, "waiting", waits.id + ".json")), "the bridge keeps its queue in files");
      // 0.7.2 had no Work Queue. Items made on the short-lived bridge stay
      // in its files. The public update starts a new, empty queue.
      const queue = path.join(run, "work-queue");
      const files = fs.readdirSync(queue, { recursive: true })
        .map(name => path.join(queue, name)).filter(file => fs.statSync(file).isFile())
        .map(file => [file, fs.readFileSync(file)]);
      assert.ok(files.some(([, bytes]) => bytes.includes(item)), "the bridge saved the item on disk");
      const switching = performance.now();
      publish = true; for (const res of pending) res.end(signed);
      await until(selected, log, 120000);
      await until(() => {
        if (restartError) throw restartError;
        return !fs.existsSync(previous);
      }, log, keeperTrialMs);
      // At confirmation the new resident must already be there. Never wait for a later start to pass.
      assert.ok(selected() && !fs.existsSync(path.join(run, "update-cannot")), log());
      const current = readJSON(path.join(run, "serve.json"));
      assert.notEqual(current.pid, old.pid);
      assert.equal(current.pid, running.child.pid);
      const info = await request(current, "GET", "kuvo/info");
      assert.equal(info.status, 200, info.text);
      assert.ok(current.generation);
      assert.equal(info.json.serverGeneration, current.generation);
      const list = await queueReady((method, route) => request(current, method, route, undefined, headers), "kuvo/work-queue?owner=all");
      assert.deepEqual(list.json.items, []);
      const missing = await request(current, "GET", route, undefined, headers);
      assert.equal(missing.status, 404, missing.text);
      for (const [file, bytes] of files) assert.deepEqual(fs.readFileSync(file), bytes, path.relative(queue, file));
      assert.deepEqual(await chosenOn(current), [false, "askFirst", false]);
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
      assert.equal(fs.readFileSync(path.join(home, "chats/c1/notes.md"), "utf8"), original);
      // Check the earlier app's conversations, project rule and sign-ins in
      // the new home, independently of the turn we started on the bridge.
      const db = new DatabaseSync(path.join(home, "data/opencode/opencode.db"), { readOnly: true });
      try {
        assert.deepEqual(db.prepare("SELECT title FROM session_v2 ORDER BY title").all().map(row => row.title),
          ["chat", "chat (fork #1)", "git edit", "in worktree", "plain"]);
        assert.equal(db.prepare("SELECT count(*) AS n FROM session_message").get().n, 13);
        assert.ok(db.prepare("SELECT 1 FROM permission WHERE id='psv_kept1' AND action='edit'").get());
        assert.ok(db.prepare("SELECT 1 FROM credential WHERE id='crd_1' AND label='Work'").get());
        assert.ok(db.prepare("SELECT 1 FROM account WHERE id='acc_1'").get());
      } finally {
        db.close();
      }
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
    // Besides its conversations: a bot, a message that waits in the bot's, and what was chosen in Settings.
    const bot = "bot_installer", talk = "ses_installer_bot", waits = { id: "msg_installerWaits", text: "Waits through the move" };
    write(path.join(app.S, "bots", bot, "bot.json"), encode({ kuvo: 1, id: bot, name: "Garden" }));
    write(path.join(app.S, "bots", bot, "session"), talk);
    seedSession(app.S, talk);
    write(path.join(app.S, "agents/sessions", talk, "agent.json"), encode({ inbox: [{ ...waits, files: [], delivery: "queue" }], threads: {} }));
    chooseInApp(app);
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
      const get = async route => (await request(ready, "GET", route, undefined, headers)).json;
      assert.deepEqual(await chosenOn(ready), [false, "askFirst", false]);
      const row = (await get("kuvo/bots")).bots?.find(row => row.id === bot);
      assert.deepEqual([row?.name, row?.session], ["Garden", talk]);
      const queue = await until(async () => {
        const said = await get(`kuvo/sessions/${talk}/queue?items=1`);
        return said?.items?.length && said;
      }, "the message that waited isn't there");
      assert.deepEqual(queue.items.map(item => item.id), [waits.id], JSON.stringify(queue));
      const listed = Object.values((await get("kuvo/sessions/list")).sessions).map(row => row.title);
      for (const title of ["chat", "chat (fork #1)", "git edit", "in worktree", "plain", "Claude fixture"]) assert.ok(listed.includes(title), `${title}: ${listed}`);
    } finally {
      await resident.stop();
    }
    await checkReleasedMachine(t, { root, tag, fixture, environment, install, installedRelease });
  }
});
