import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import path from "node:path";
import { boxBinary, isolatedEnv, readJSON, request, scratch, typescriptRuntime, until, write } from "./adapter.mjs";
import { loadWire } from "./paired.mjs";
import { bench } from "./bench.mjs";
import { digest, encode, envelope as signEnvelope, keypair, target } from "./install-media.mjs";

export const envelope = (body, key, claimed) => signEnvelope(
  body.kuvo === "box/1" && body.launch === "rust" && body.switchAt === undefined
    ? { ...body, switchAt: new Date(0).toISOString() } : body, key, claimed);

const { peerTransferMs, keeperTrialMs } = readJSON(new URL("../../box/resources/shared/fleet-timing.json", import.meta.url));
export { keeperTrialMs };
export const releaseReturnMs = peerTransferMs + keeperTrialMs;
export const firstPreparationMs = 90_000;

// The loopback sandbox refuses to execute setuid programs. The shell keeper
// needs ps to identify its own resident. Give just this fixture an ordinary
// executable, signed locally like the Helper stand-in.
export function keeperTools(tools, env) {
  if (process.platform !== "darwin") return;
  const ps = path.join(tools, "ps");
  write(ps, fs.readFileSync("/bin/ps"), { mode: 0o700 });
  execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", ps], { env, stdio: "pipe" });
}

export function privateWindowsHome(home) {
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

export function box(t) {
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

export async function fixtureReleaseFeed(t, packBytes, { holdPack = false, engines = {}, engineVersion = "2.2.6" } = {}) {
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

export async function pairedUpdateComputers(t, { agents = false } = {}) {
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

export function referenceMailCodec(t) {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  return loadWire(path.join(root, "box"), isolatedEnv(root));
}

export async function releaseMailPeer(t, relay, observer, seed) {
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
