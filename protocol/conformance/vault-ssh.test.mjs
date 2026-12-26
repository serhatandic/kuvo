// The real Rust holder starts a fixture command with Kuvo's SSH socket. The
// program signs through that inherited socket: no private key is staged for it.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { boxBinary, holderAddress, launch, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { sessionOf } from "./engine.mjs";
import { scriptedCodex } from "./codex.mjs";

const app = { "x-kuvo-from": "app" };
const vault = "kuvo/vault";
const unix = process.platform !== "win32";
const keygen = unix ? "ssh-keygen" : path.join(process.env.SystemRoot, "System32", "OpenSSH", "ssh-keygen.exe");

test("pasting a private key preserves its lines and generation returns only a public key", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Vault SSH");
  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const generated = await ask("POST", vault + "/items", { kind: "key", name: "Generated", generate: "ed25519" }, app);
  assert.equal(generated.status, 200, generated.text);
  assert.match(generated.json.item.sshPublicKey, /^ssh-ed25519 [A-Za-z0-9+/=]+/);
  const fingerprint = key => "SHA256:" + createHash("sha256").update(Buffer.from(key.split(" ")[1], "base64")).digest("base64").replace(/=+$/, "");
  assert.equal(generated.json.item.sshKeyType, "Ed25519");
  assert.equal(generated.json.item.sshKeyBits, 256);
  assert.equal(generated.json.item.sshFingerprint, fingerprint(generated.json.item.sshPublicKey));
  assert.ok(!generated.text.includes("PRIVATE KEY"));
  const bad = await ask("POST", vault + "/items", { kind: "key", name: "Invalid generation", generate: "dsa" }, app);
  assert.equal(bad.status, 400, bad.text);
  const invalid = await ask("POST", vault + "/items", { kind: "key", name: "Invalid key", values: { private_key: "not a private key" } }, app);
  assert.equal(invalid.status, 400, invalid.text);
  // Generate a synthetic PKCS8 PEM in memory. This also exercises the
  // platform-independent parser on native Windows with no SSH client.
  const { privateKey, publicKey: publicPart } = generateKeyPairSync("ed25519");
  const pasted = privateKey.export({ type: "pkcs8", format: "pem" });
  const raw = publicPart.export({ type: "spki", format: "der" }).subarray(-32);
  const put = bytes => {
    const prefix = Buffer.alloc(4);
    prefix.writeUInt32BE(bytes.length);
    return Buffer.concat([prefix, bytes]);
  };
  const publicKey = "ssh-ed25519 " + Buffer.concat([put(Buffer.from("ssh-ed25519")), put(raw)]).toString("base64");
  const imported = await ask("POST", vault + "/items", { kind: "key", name: "Pasted", values: { private_key: pasted } }, app);
  assert.equal(imported.status, 200, imported.text);
  assert.equal(imported.json.item.sshPublicKey.split(" ").slice(0, 2).join(" "), publicKey);
  assert.equal(imported.json.item.sshFingerprint, fingerprint(publicKey));
  assert.equal(imported.json.item.sshKeyType, "Ed25519");
  assert.equal(imported.json.item.sshKeyBits, 256);
  const listing = (await ask("GET", vault, undefined, app)).json;
  assert.equal(listing.state.sshAgent, true, listing.state.sshAgentReason);
  assert.equal(listing.state.sshAgentReason, undefined);
  const listed = listing.items.find(item => item.id === imported.json.item.id);
  assert.equal(listed.sshFingerprint, imported.json.item.sshFingerprint);
  const changed = await ask("PATCH", vault + "/items/" + generated.json.item.id, { values: { private_key: pasted } }, app);
  assert.equal(changed.status, 200, changed.text);
  assert.equal(changed.json.item.sshFingerprint, fingerprint(publicKey));
  assert.deepEqual((await ask("POST", vault + "/items/" + imported.json.item.id + "/same", { values: { private_key: pasted } }, app)).json, { same: true });
  assert.ok(!imported.text.includes("PRIVATE KEY"));
});

test("checking pasted SSH keys needs a client and never makes or changes a vault", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Vault SSH checks");
  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const route = vault + "/ssh-key/check";
  const before = await ask("GET", vault, undefined, app);
  assert.equal(before.status, 200, before.text);
  assert.equal(before.json.state.made, false);
  for (const file of ["items.json", "vault.db"]) assert.ok(!fs.existsSync(path.join(box.home, "box/vault", file)), file);
  const fixtures = [
    ["ed25519", {}, "Ed25519", 256],
    ["rsa", { modulusLength: 2048 }, "RSA", 2048],
    ["ec", { namedCurve: "P-256" }, "ECDSA", 256],
    ["ec", { namedCurve: "P-384" }, "ECDSA", 384],
    ["ec", { namedCurve: "P-521" }, "ECDSA", 521],
  ];
  for (const [algorithm, options, type, bits] of fixtures) {
    const { privateKey } = generateKeyPairSync(algorithm, options);
    const pasted = privateKey.export({ type: "pkcs8", format: "pem" });
    const check = await ask("POST", route, { privateKey: pasted }, app);
    assert.equal(check.status, 200, check.text);
    assert.equal(check.json.sshKeyType, type);
    assert.equal(check.json.sshKeyBits, bits);
    assert.match(check.json.sshFingerprint, /^SHA256:[A-Za-z0-9+/]{43}$/);
    assert.ok(!check.text.includes("PRIVATE KEY"));
  }
  const { privateKey } = generateKeyPairSync("ed25519");
  const encrypted = privateKey.export({ type: "pkcs8", format: "pem", cipher: "aes-256-cbc", passphrase: "fixture-passphrase" });
  const denied = await ask("POST", route, { privateKey: encrypted }, app);
  assert.equal(denied.status, 400, denied.text);
  assert.match(denied.json.message, /has a passphrase.*ssh-keygen -p/);
  const invalid = await ask("POST", route, { privateKey: "not a key" }, app);
  assert.equal(invalid.status, 400, invalid.text);
  assert.match(invalid.json.message, /isn't a private key/);
  const pasted = privateKey.export({ type: "pkcs8", format: "pem" });
  const unauthorized = await ask("POST", route, { privateKey: pasted });
  assert.equal(unauthorized.status, 403, unauthorized.text);
  const after = await ask("GET", vault, undefined, app);
  assert.deepEqual(after.json, before.json);
  for (const file of ["items.json", "vault.db"]) assert.ok(!fs.existsSync(path.join(box.home, "box/vault", file)), file);
  const checked = await ask("POST", route, { privateKey: pasted }, app);
  const made = await ask("POST", vault + "/items", { kind: "key", name: "Checked", values: { private_key: pasted } }, app);
  assert.equal(made.status, 200, made.text);
  for (const field of ["sshKeyType", "sshKeyBits", "sshFingerprint"]) {
    assert.equal(made.json.item[field], checked.json[field]);
  }
  const login = await ask("POST", vault + "/items", { kind: "login", name: "Fixture", sites: ["fixture.test"], values: { password: "fixture-password" } }, app);
  assert.equal(login.status, 200, login.text);
  for (const field of ["sshKeyType", "sshKeyBits", "sshFingerprint"]) {
    assert.ok(!(field in login.json.item));
  }
});

function assertEndpoint(socket) {
  assert.ok(socket && path.isAbsolute(socket));
  if (unix) {
    assert.equal(fs.lstatSync(socket).mode & 0o777, 0o600);
    assert.equal(fs.lstatSync(socket).isSocket(), true);
  } else {
    assert.match(socket, /^\\\\\.\\pipe\\kuvo-[a-f0-9]{64}$/);
  }
}

async function retired(socket) {
  if (unix) return !fs.existsSync(socket);
  // A busy pipe still exists. Only a missing name proves the last instance closed.
  return new Promise(resolve => {
    const client = net.createConnection(socket);
    client.once("connect", () => { client.destroy(); resolve(false); });
    client.once("error", error => resolve(error.code === "ENOENT"));
  });
}

async function holderComputer(t, name) {
  // Close holders before the bench removes their working folders on Windows.
  const holders = [];
  t.after(() => Promise.all(holders.map(holder => holder.stop())));
  const { computer } = await bench(t);
  const box = await computer(name);
  // Windows OpenSSH exits before reading its arguments without ProgramData.
  if (!unix) box.env.ProgramData = box.env.HOME;
  const folder = path.join(box.home, "run", "agents", "hold");
  fs.mkdirSync(folder, { recursive: true, mode: 0o700 });
  const start = (session, cwd, agent) => startHolder(t, holders, box, folder, session, cwd, agent);
  return { box, folder, start };
}

async function startHolder(t, holders, box, folder, session, elsewhere, agent) {
  const holderId = randomBytes(6).toString("hex");
  const key = randomBytes(24).toString("hex");
  const holder = launch(boxBinary().file, ["hold", folder, holderId, "raw"], { ...box.env, KUVO_HOME: box.home }, elsewhere, "pipe");
  holders.push(holder);
  const starting = createInterface({ input: holder.child.stdout })[Symbol.asyncIterator]();
  holder.child.stdin.end(JSON.stringify({
    key, spec: { command: [process.execPath, agent], cwd: elsewhere,
      bridge: process.pid, meta: { kind: "claude", session }, orphan: 10000, linger: 100,
    },
  }));
  const ready = JSON.parse((await starting.next()).value);
  assert.equal(ready.ready, "hold/1", holder.log());
  const controller = net.createConnection(holderAddress(folder, holderId));
  controller.on("error", () => {});
  t.after(() => controller.destroy());
  const frames = createInterface({ input: controller })[Symbol.asyncIterator]();
  controller.write(JSON.stringify({ hello: "hold/1", key, generation: 1 }) + "\n");
  assert.equal(JSON.parse((await frames.next()).value).hello, "hold/1");
  return { holderId, holder, controller };
}

test("a bot's real holder signs with a vault key through its inherited private socket", { timeout: 60000 }, async t => {
  const { box, folder, start } = await holderComputer(t, "Vault SSH");
  const bot = "bot_vaultsign", session = "ses_vaultsign";
  const project = path.join(box.home, "project");
  const elsewhere = path.join(box.home, "elsewhere");
  fs.mkdirSync(project);
  fs.mkdirSync(elsewhere);
  box.engine.sessions.push(sessionOf({ id: session, title: "Vault signer", directory: project }));
  write(path.join(box.home, "bots", bot, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Vault signer" }));
  write(path.join(box.home, "bots", bot, "session"), session);
  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const made = await ask("POST", vault + "/items", { kind: "key", name: "Signing key", generate: "ed25519" }, app);
  assert.equal(made.status, 200, made.text);
  const item = made.json.item;
  // Step 5's default grant must be removed before testing a real limit.
  const grants = (await ask("GET", vault, undefined, app)).json.grants;
  if (grants.some(grant => grant.item === item.id && grant.who?.bots === true)) {
    assert.equal((await ask("POST", vault + "/grants", { item: item.id, who: { bots: true }, how: null }, app)).status, 200);
  }
  assert.equal((await ask("POST", vault + "/grants", { item: item.id, who: { bot }, how: "own" }, app)).status, 200);
  const fallback = await ask("POST", vault + "/items", { kind: "key", name: "Unscoped key", generate: "ed25519" }, app);
  assert.equal(fallback.status, 200, fallback.text);
  const fallbackItem = fallback.json.item;
  const fallbackGrants = (await ask("GET", vault, undefined, app)).json.grants;
  if (!fallbackGrants.some(grant => grant.item === fallbackItem.id && grant.who?.bots === true)) {
    assert.equal((await ask("POST", vault + "/grants", { item: fallbackItem.id, who: { everyone: true }, how: "own" }, app)).status, 200);
  }
  const publicFile = path.join(elsewhere, "fixture.pub");
  const message = path.join(elsewhere, "message");
  const fallbackFile = path.join(elsewhere, "fallback.pub");
  const allowed = path.join(elsewhere, "allowed_signers");
  const report = path.join(elsewhere, "agent-report.json");
  write(publicFile, item.sshPublicKey + "\n");
  write(fallbackFile, fallbackItem.sshPublicKey + "\n");
  write(message, "A synthetic signing fixture");
  write(allowed, "fixture " + item.sshPublicKey + "\n");
  const agent = path.join(elsewhere, "agent.mjs");
  write(agent, `
import fs from "node:fs";
import { execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
for await (const line of createInterface({input:process.stdin})) {
  if (line === "sign" || line === "sign-fallback") {
    const marker = ["-----BEGIN", "OPENSSH PRIVATE KEY-----"].join(" ");
    let signed = false, problem;
    try {
      execFileSync(${JSON.stringify(keygen)}, ["-Y","sign","-q","-f",line==="sign-fallback"?${JSON.stringify(fallbackFile)}:${JSON.stringify(publicFile)},"-n","file",${JSON.stringify(message)}],{stdio:"pipe",timeout:8000});
      signed = true;
    } catch (error) {
      problem = error.stderr?.toString() || error.message;
    } finally {
      fs.writeFileSync(${JSON.stringify(report)},JSON.stringify({
        socket:process.env.SSH_AUTH_SOCK ?? null,
        gitSsh:process.env.GIT_SSH,
        leaked:Object.values(process.env).some(value=>value.includes(marker)),
        signed, problem
      }));
    }
    console.log("signed");
  } else if (line === "done") process.exit(0);
}
`);
  const { holderId, holder, controller } = await start(session, elsewhere, agent);
  controller.write(JSON.stringify({ i: "sign" }) + "\n");
  const outcome = await until(() => fs.existsSync(report) && readJSON(report), () => "The agent did not sign: " + holder.log());
  assert.equal(outcome.signed, true, outcome.problem);
  assert.equal(outcome.leaked, false);
  assertEndpoint(outcome.socket);
  if (!unix) assert.equal(path.normalize(outcome.gitSsh).toLowerCase(), path.join(path.dirname(keygen), "ssh.exe").toLowerCase());
  execFileSync(keygen, ["-Y","verify","-q","-f",allowed,"-I","fixture","-n","file","-s",message+".sig"], {
    env: box.env, input: fs.readFileSync(message), stdio: ["pipe","ignore","ignore"],
  });
  const activity = await ask("GET", vault + "/activity", undefined, app);
  assert.ok(activity.json.entries.some(entry => entry.what === "used" && entry.program === "ssh" &&
    entry.holder === holderId && entry.session === session), "the signature is attributed to its holder and bot's conversation");
  const stranger = "ses_other_vault";
  box.engine.sessions.push(sessionOf({ id: stranger, title: "Other", directory: elsewhere }));
  // Even with the same working directory and public key, this holder
  // gets a different endpoint and cannot use the bot's grant.
  fs.rmSync(report);
  fs.rmSync(message + ".sig");
  const other = await start(stranger, elsewhere, agent);
  other.controller.write(JSON.stringify({ i: "sign" }) + "\n");
  const denied = await until(() => fs.existsSync(report) && readJSON(report), "The other holder did not sign or refuse");
  assertEndpoint(denied.socket);
  assert.notEqual(denied.socket, outcome.socket);
  assert.equal(denied.signed, false);
  assert.equal(fs.existsSync(message + ".sig"), false);
  // A missing or broken pipe must not count as a refusal.
  fs.rmSync(report);
  other.controller.write(JSON.stringify({ i: "sign-fallback" }) + "\n");
  const unscoped = await until(() => fs.existsSync(report) && readJSON(report), "The other holder did not answer");
  assert.equal(unscoped.socket, denied.socket);
  assert.equal(unscoped.signed, true, unscoped.problem);
  fs.rmSync(message + ".sig");
  other.controller.write(JSON.stringify({ i: "done" }) + "\n");
  await other.holder.exited;
  await until(() => retired(denied.socket), "The other holder's endpoint was not retired");

  // A grant removed while the original holder is running stops it too.
  const grant = how => ask("POST", vault + "/grants", { item: item.id, who: { bot }, how }, app);
  assert.equal((await grant(null)).status, 200);
  fs.rmSync(report);
  controller.write(JSON.stringify({ i: "sign" }) + "\n");
  const revoked = await until(() => fs.existsSync(report) && readJSON(report), "The holder did not answer after revocation");
  assert.equal(revoked.signed, false);
  assert.equal(revoked.socket, outcome.socket);
  assert.equal(fs.existsSync(message + ".sig"), false);
  assert.equal((await grant("own")).status, 200);

  // The same holder becomes shared, with two recorded roots: its socket
  // is unchanged but no longer identifies a specific bot or project.
  controller.write(JSON.stringify({ meta: { session: null, turns: {
    first: { session, from: 0 }, second: { session: stranger, from: 0 },
  } } }) + "\n");
  const recordPath = path.join(folder, holderId + ".json");
  await until(() => readJSON(recordPath).meta.turns?.second, "The shared holder did not publish its active roots");
  fs.rmSync(report);
  controller.write(JSON.stringify({ i: "sign" }) + "\n");
  const refused = await until(() => fs.existsSync(report) && readJSON(report), "The shared holder did not finish its scoped request");
  assert.equal(refused.signed, false);
  assert.equal(refused.socket, outcome.socket);
  assert.equal(fs.existsSync(message + ".sig"), false);
  // One active turn on a shared process is still not proof: other idle
  // conversations can have children using its socket.
  controller.write(JSON.stringify({meta:{turns:{first:{session,from:0},second:null}}})+"\n");
  await until(()=>!readJSON(recordPath).meta.turns?.second,"The second turn did not leave");
  fs.rmSync(report);
  controller.write(JSON.stringify({i:"sign"})+"\n");
  const lone = await until(()=>fs.existsSync(report)&&readJSON(report),"A lone active turn did not finish its scoped request");
  assert.equal(lone.signed,false,"one active turn is only a hint on a shared holder");
  fs.rmSync(report);
  controller.write(JSON.stringify({ i: "sign-fallback" }) + "\n");
  const usable = await until(() => fs.existsSync(report) && readJSON(report), "The shared holder did not finish its unscoped request");
  assert.equal(usable.signed, true, usable.problem);
  assert.equal(usable.leaked, false);
  // No private key file was staged in the fixture agent's environment or
  // working tree. Regular files only; never follow a link to another place.
  const marker = Buffer.from(["-----BEGIN", "OPENSSH PRIVATE KEY-----"].join(" "));
  const files = [box.home];
  while (files.length) {
    for (const entry of fs.readdirSync(files.pop(), { withFileTypes: true })) {
      if (entry.isSymbolicLink()) continue;
      const file = path.join(entry.parentPath ?? entry.path, entry.name);
      if (entry.isDirectory()) files.push(file);
      else if (entry.isFile()) assert.ok(!fs.readFileSync(file).includes(marker), "a plaintext private key appeared in the fixture: " + file);
    }
  }
  controller.write(JSON.stringify({ i: "done" }) + "\n");
  await holder.exited;
  await until(() => retired(outcome.socket), "The ended holder's socket was not retired");
});

// Codex's app-server is shared. Its native thread configuration gets the
// exact conversation socket, distinct from the holder's shared fallback.
test("Codex's native thread config names its own SSH socket", { timeout: 60000 }, async () => {
  const codex = await scriptedCodex({});
  const session = "ses_vault_codex";
  try {
    codex.seed(session, { directory: codex.root });
    await codex.start();
    await codex.prompt(session, "Fixture turn.");
    await codex.idles(session);
    const started = codex.sent("thread/start").find(message => message.params?.config?.["shell_environment_policy.set.OPENCODE_SESSION_ID"] === session);
    assert.ok(started, "Codex's actual thread start was not recorded");
    const socket = started.params.config["shell_environment_policy.set.SSH_AUTH_SOCK"];
    assertEndpoint(socket);
  } finally {
    await codex.close();
  }
});

// A project the person asks for on this computer is cloned over ssh by the box's own git. With no
// agent of its own here (a sandbox, say), it signs through the Vault: with a key every bot may use
// as its own, never one kept for one bot, and its socket is gone once the clone ends.
test("the box's own clone signs over ssh with a key every bot may use, never one kept for one bot", { timeout: 60000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Vault clone");
  if (!unix) box.env.ProgramData = box.env.HOME;
  const beside = path.dirname(box.home);
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, env: box.env, encoding: "utf8" }).trim();
  // The repository the address names, served by the ssh stand-in below.
  const source = path.join(beside, "source");
  fs.mkdirSync(source);
  git(source, "-c", "init.defaultBranch=main", "init", "-q");
  fs.writeFileSync(path.join(source, "a.txt"), "a");
  git(source, "add", ".");
  git(source, "commit", "-qm", "first");
  const bare = path.join(beside, "app.git");
  git(beside, "clone", "-q", "--bare", source, bare);
  const head = git(bare, "rev-parse", "HEAD");

  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const key = async name => {
    const made = await ask("POST", vault + "/items", { kind: "key", name, generate: "ed25519" }, app);
    assert.equal(made.status, 200, made.text);
    return made.json.item;
  };
  const shared = await key("Every bot's key");
  const grants = (await ask("GET", vault, undefined, app)).json.grants;
  if (!grants.some(grant => grant.item === shared.id && grant.who?.bots === true && grant.how === "own")) {
    assert.equal((await ask("POST", vault + "/grants", { item: shared.id, who: { bots: true }, how: "own" }, app)).status, 200);
  }
  const kept = await key("One bot's key");
  assert.equal((await ask("POST", vault + "/grants", { item: kept.id, who: { bots: true }, how: null }, app)).status, 200);
  assert.equal((await ask("POST", vault + "/grants", { item: kept.id, who: { bot: "bot_onlythisone" }, how: "own" }, app)).status, 200);

  // ssh as git runs it (`ssh.variant` simple: the host, then the command): it signs with each key
  // through the socket it was given, then serves the repository.
  const report = path.join(beside, "ssh-report.json");
  const sharedFile = path.join(beside, "shared.pub"), keptFile = path.join(beside, "kept.pub");
  const message = path.join(beside, "message");
  write(sharedFile, shared.sshPublicKey + "\n");
  write(keptFile, kept.sshPublicKey + "\n");
  write(message, "A synthetic signing fixture");
  const ssh = path.join(beside, "ssh.mjs");
  write(ssh, `
import fs from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
const signs = file => { try { fs.rmSync(${JSON.stringify(message)} + ".sig", { force: true });
  execFileSync(${JSON.stringify(keygen)}, ["-Y","sign","-q","-f",file,"-n","file",${JSON.stringify(message)}], { stdio: "ignore", timeout: 8000 }); return true; } catch { return false; } };
const [host, command] = process.argv.slice(2);
fs.writeFileSync(${JSON.stringify(report)}, JSON.stringify({ host, command, socket: process.env.SSH_AUTH_SOCK ?? null,
  shared: signs(${JSON.stringify(sharedFile)}), kept: signs(${JSON.stringify(keptFile)}) }));
process.exit(spawnSync("git", ["upload-pack", ${JSON.stringify(bare)}], { stdio: "inherit" }).status ?? 1);
`);
  fs.appendFileSync(box.env.GIT_CONFIG_GLOBAL, `[core]\n\tsshCommand = '${process.execPath.replaceAll("\\", "/")}' '${ssh.replaceAll("\\", "/")}'\n[ssh]\n\tvariant = simple\n`);

  const folder = path.join(beside, "projects", "app");
  const made = await ask("POST", "kuvo/projects/new", { name: "app", folder, clone: "git@example.invalid:team/app.git" }, app);
  assert.equal(made.status, 201, made.text);
  assert.equal(made.json.project.directory, folder);
  assert.equal(git(folder, "rev-parse", "HEAD"), head);
  const said = readJSON(report);
  assert.equal(said.host, "git@example.invalid");
  assert.ok(said.socket && path.isAbsolute(said.socket));
  assert.equal(said.shared, true, "a key every bot may use signs");
  assert.equal(said.kept, false, "a key kept for one bot doesn't");
  await until(() => retired(said.socket), "the clone's socket is gone once it ended");
  const activity = await ask("GET", vault + "/activity", undefined, app);
  assert.ok(activity.json.entries.some(entry => entry.what === "used" && entry.program === "ssh" && entry.item === shared.id
    && entry.holder?.startsWith("clone-")), "the signature is recorded as the clone's");
});
