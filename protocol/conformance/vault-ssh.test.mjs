// The real Rust holder starts a fixture command with Kuvo's SSH socket. The
// program signs through that inherited socket: no private key is staged for it.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { generateKeyPairSync, randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { boxBinary, launch, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { sessionOf } from "./engine.mjs";
import { scriptedCodex } from "./codex.mjs";

const app = { "x-kuvo-from": "app" };
const vault = "kuvo/vault";
const rust = !boxBinary().typescript;
const unix = process.platform !== "win32";

test("pasting a private key preserves its lines and generation returns only a public key", { skip: !rust, timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Vault SSH");
  const proc = box.start();
  const ask = box.connect(await proc.ready());
  const generated = await ask("POST", vault + "/items", { kind: "key", name: "Generated", generate: "ed25519" }, app);
  assert.equal(generated.status, 200, generated.text);
  assert.match(generated.json.item.sshPublicKey, /^ssh-ed25519 [A-Za-z0-9+/=]+/);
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
  assert.deepEqual((await ask("POST", vault + "/items/" + imported.json.item.id + "/same", { values: { private_key: pasted } }, app)).json, { same: true });
  assert.ok(!imported.text.includes("PRIVATE KEY"));
});

test("a bot's real holder signs with a vault key through its inherited private socket", { skip: !rust || !unix, timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Vault SSH");
  const folder = path.join(box.home, "run", "agents", "hold");
  fs.mkdirSync(folder, { recursive: true, mode: 0o700 });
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
    let signed = false;
    try {
      execFileSync("ssh-keygen", ["-Y","sign","-q","-f",line==="sign-fallback"?${JSON.stringify(fallbackFile)}:${JSON.stringify(publicFile)},"-n","file",${JSON.stringify(message)}],{stdio:"ignore",timeout:8000});
      signed = true;
    } catch {
      // A scoped key must not sign when this holder is ambiguous.
    } finally {
      fs.writeFileSync(${JSON.stringify(report)},JSON.stringify({
        socket:process.env.SSH_AUTH_SOCK ?? null,
        leaked:Object.values(process.env).some(value=>value.includes(marker)),
        signed
      }));
    }
    console.log("signed");
  } else if (line === "done") process.exit(0);
}
`);
  const holderId = randomBytes(6).toString("hex");
  const key = randomBytes(24).toString("hex");
  const holder = launch(boxBinary().file, ["hold", folder, holderId, "raw"], { ...box.env, KUVO_HOME: box.home }, elsewhere, "pipe");
  t.after(() => holder.stop());
  const starting = createInterface({ input: holder.child.stdout })[Symbol.asyncIterator]();
  holder.child.stdin.end(JSON.stringify({
    key, spec: { command: [process.execPath, agent], cwd: elsewhere,
      bridge: process.pid, meta: { kind: "claude", session }, orphan: 10000, linger: 100,
    },
  }));
  const ready = JSON.parse((await starting.next()).value);
  assert.equal(ready.ready, "hold/1", holder.log());
  const controller = net.createConnection(path.join(folder, holderId + ".sock"));
  controller.on("error", () => {});
  t.after(() => controller.destroy());
  const frames = createInterface({ input: controller })[Symbol.asyncIterator]();
  controller.write(JSON.stringify({ hello: "hold/1", key, generation: 1 }) + "\n");
  assert.equal(JSON.parse((await frames.next()).value).hello, "hold/1");
  controller.write(JSON.stringify({ i: "sign" }) + "\n");
  const outcome = await until(() => fs.existsSync(report) && readJSON(report), () => "The agent did not sign: " + holder.log());
  assert.equal(outcome.signed, true);
  assert.equal(outcome.leaked, false);
  assert.ok(outcome.socket && path.isAbsolute(outcome.socket));
  assert.equal(fs.lstatSync(outcome.socket).mode & 0o777, 0o600);
  assert.equal(fs.lstatSync(outcome.socket).isSocket(), true);
  execFileSync("ssh-keygen", ["-Y","verify","-q","-f",allowed,"-I","fixture","-n","file","-s",message+".sig"], {
    env: box.env, input: fs.readFileSync(message), stdio: ["pipe","ignore","ignore"],
  });
  const activity = await ask("GET", vault + "/activity", undefined, app);
  assert.ok(activity.json.entries.some(entry => entry.what === "used" && entry.program === "ssh" &&
    entry.holder === holderId && entry.session === session), "the signature is attributed to its holder and bot's conversation");
  // The same holder becomes shared, with two recorded roots: its socket
  // is unchanged but no longer identifies a specific bot or project.
  const stranger = "ses_other_vault";
  box.engine.sessions.push(sessionOf({ id: stranger, title: "Other", directory: elsewhere }));
  controller.write(JSON.stringify({ meta: { session: null, turns: {
    first: { session, from: 0 }, second: { session: stranger, from: 0 },
  } } }) + "\n");
  const recordPath = path.join(folder, holderId + ".json");
  await until(() => readJSON(recordPath).meta.turns?.second, "The shared holder did not publish its active roots");
  fs.rmSync(report);
  fs.rmSync(message + ".sig");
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
  assert.equal(usable.signed, true, "the unscoped grant still works on an ambiguous holder");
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
  await until(() => !fs.existsSync(outcome.socket), "The ended holder's socket was not retired");
});

// Codex's app-server is shared. Its native thread configuration gets the
// exact conversation socket, distinct from the holder's shared fallback.
test("Codex's native thread config names its own SSH socket", { skip: !rust || !unix, timeout: 60000 }, async () => {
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
    assert.equal(typeof socket, "string");
    assert.ok(path.isAbsolute(socket));
    assert.equal(fs.lstatSync(socket).mode & 0o777, 0o600);
    assert.equal(fs.lstatSync(socket).isSocket(), true);
  } finally {
    await codex.close();
  }
});
