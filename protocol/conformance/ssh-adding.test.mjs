import assert from "node:assert/strict";
import { createHash, createHmac, generateKeyPairSync, sign } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { addSshStandIn } from "./stand-ins/add-ssh-stand-in.mjs";
import { boxBinary, boxCommand, holdWindowsFile, isolatedEnv, launch, privateHome, readJSON, relayAddress, request, scratch, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { nativeSignIns } from "./engine.mjs";
import { accountStore, installOpenCode, openCodeSignIns, openCodeStore, signedInBefore, signedInBeforeAt, storedSignIns, withOpenCode, withoutOpenCode } from "./stand-ins/opencode-sign-ins.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { loadWire, relayDesktop, wireFixture } from "./paired.mjs";
import { keypair, linuxInstallMedia } from "./install-media.mjs";
import { onWsl, windowsSide, wslSession } from "./wsl-side.mjs";

// On Linux an add installs the running signed release there ("SSH Add installs a Linux computer…").
// These cases' main runs a loose program, so their Linux runs wait for a signed-release fixture.
const looseOnLinux = process.platform === "linux" && "A Linux add installs the signed release; this case's main runs a loose program.";
// #5094's cases give "another system" its pack; on a Linux main, Linux is its own system.
const crossOnLinux = process.platform === "linux" && "On a Linux main, Linux isn't another system: see the Linux install case.";


test("a transient addressed SSH Add refuses start, answer and cancel after authenticating", {
  skip: process.platform !== "darwin" || !fs.existsSync(wireFixture) && "Build the reference Noise fixture",
  timeout: 100_000,
}, async t => {
  const binary = boxBinary();
  const root = fs.realpathSync(scratch());
  const env = isolatedEnv(root);
  const home = path.join(root, "box");
  privateHome(home);
  const children = [];
  const helper = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const send = (status, value) => res.writeHead(status, { "content-type": "application/json", "x-kuvo-host-version": "1" }).end(JSON.stringify(value));
    if (req.url === "/hello") {
      const { nonce } = JSON.parse(Buffer.concat(chunks));
      return send(200, { proof: createHmac("sha256", password).update(`kuvo-host-hello\0${nonce}\0${req.headers.host}`).digest("hex") });
    }
    if (req.url === "/link/identity" && req.headers.authorization === `Bearer ${password}`) return send(200, identity);
    return send(403, {});
  });
  t.after(async () => {
    await Promise.all(children.map(child => child.stop()));
    helper.closeAllConnections();
    await new Promise(resolve => helper.close(resolve));
    fs.rmSync(root, { recursive: true, force: true });
  });
  const relay = { url: "ws://127.0.0.1:1" };
  const wire = await loadWire(home, env);
  const device = Buffer.alloc(32, 81);
  const pairedDevice = { key: wire.publicOf(device).toString("base64url"), name: "Paired desktop", kind: "desktop", pairing: "fixture" };
  const { main } = seedPeerSetup(home, relay.url, 1, 2, undefined, {}, roster => {
    roster.boxes[0].kind = "mac";
    roster.devices.phones.push(pairedDevice);
  });
  const linkFile = path.join(home, "run", "link.json");
  const { key, secret, sign, ...link } = readJSON(linkFile);
  link.phones = [{ ...pairedDevice, from: "pair", added: 1 }];
  const identity = { key, secret, sign };
  write(linkFile, JSON.stringify(link), { mode: 0o600 });
  write(path.join(home, "box", "kind"), "mac\n");
  write(path.join(home, "run", "mac-link.json"), JSON.stringify({ phones: true, relay: relay.url }));
  const password = "transient-helper";
  await new Promise(resolve => helper.listen(0, "127.0.0.1", resolve));
  write(path.join(home, "run", "host.json"), JSON.stringify({ formatVersion: 1, password, url: `http://127.0.0.1:${helper.address().port}` }), { mode: 0o600 });

  const overSsh = async (given, sender = device) => {
    const command = ["route-to"];
    const process = boxCommand(binary, home, { ...env, KUVO_KEYS_ON_HOST: "1" }, relay, command, {}, "pipe");
    children.push(process);
    const lines = createInterface({ input: process.child.stdout })[Symbol.asyncIterator]();
    const reply = async () => {
      const { value } = await lines.next();
      assert.ok(value, `SSH closed without a reply: ${process.log()}`);
      return JSON.parse(value);
    };
    const noise = new wire.IKInitiator(sender, Buffer.from(main.key, "base64url"), Buffer.from("kuvo-ssh v1"));
    const hello = noise.writeMessage1(Buffer.from('{"v":1,"client":"desktop"}')).toString("base64url");
    process.child.stdin.write(JSON.stringify({ computer: main.key, hello }) + "\n");
    const first = await reply();
    if (!first.hello) {
      process.child.stdin.end();
      return first;
    }
    const secure = noise.readMessage2(Buffer.from(first.hello, "base64url"));
    const allowed = JSON.parse(secure.payload).allowed;
    assert.equal(allowed, sender === device);
    process.child.stdin.end(allowed ? JSON.stringify({ request: secure.transport.seal(Buffer.from(JSON.stringify(given))).toString("base64url") }) + "\n" : undefined);
    return reply();
  };
  const routes = [
    { method: "POST", path: "kuvo/computers/add", body: { destination: "lab" } },
    { method: "POST", path: "kuvo/computers/add/add_fixture/answer", body: { answer: "trust", at: 1 } },
    { method: "DELETE", path: "kuvo/computers/add/add_fixture" },
  ];
  const [unpaired, ...paired] = await Promise.all([overSsh(routes[0], Buffer.alloc(32, 82)), ...routes.map(route => overSsh(route))]);
  assert.equal(unpaired.status, 503, unpaired.body);
  for (const answer of paired) assert.deepEqual(answer, {
    status: 409, routeVersion: "1", type: "application/json", computer: main.key,
    body: '{"message":"Ask this through Kuvo running on this computer: a single request can’t stay to do it."}',
  });
  assert.deepEqual(readJSON(linkFile), link, "The transient request must leave the setup unchanged.");
});

test("SSH Add trusts the selected host, copies the running Rust release and starts an enrolled resident", {
  skip: process.platform === "win32" || looseOnLinux,
  timeout: 65000,
}, async t => {
  let remote;
  t.after(() => {
    const place = remote && path.join(remote, "box", "run", "serve.json");
    if (place && fs.existsSync(place)) {
      const owned = readJSON(place).pid;
      if (Number.isSafeInteger(owned) && owned > 1) {
        try { process.kill(owned, "SIGTERM"); } catch (error) {
          if (error.code !== "ESRCH") throw error;
        }
      }
    }
  });
  const { computer, leases, relay } = await bench(t);
  const key = Buffer.concat([Buffer.from("0000000b7373682d6564323535313900000020", "hex"), Buffer.alloc(32, 8)]).toString("base64");
  let openCode;
  const main = await computer("Studio", boxBinary(), folder => {
    const fake = path.join(folder, "ssh");
    remote = path.join(folder, "remote");
    fs.mkdirSync(remote, { recursive: true });
    // (lab's own OpenCode, where the sign-ins it's given are saved.)
    openCode = remoteOpenCode(t, remote);
    addRelease(path.join(folder, "box"), boxBinary());
    const program = path.join(fake, "ssh");
    write(program, addSshStandIn, { mode: 0o700 });
    write(path.join(fake, "hostkey"), "ssh-ed25519 " + key);
    write(path.join(folder, "account", ".ssh", "config"), "Host lab\nHost *.example !ignore\nHost second\n");
    // (The switch that lets anybody with a whole invitation in is off, as in a release.)
    return { KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SSH: program, KUVO_TEST_SSH_ROOT: "box", FAKE_SSH: fake, FAKE_SSH_HOME: remote, KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:9",
      ...openCode.path(isolatedEnv(folder)) };
  });
  const ask = main.connect(await main.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json.setup;
  const headers = { "x-kuvo-from": "mac" };
  const page = () => ask("GET", "kuvo/computers/add");
  assert.ok(fs.statSync(path.join(main.home, "bin", "kuvo-box")).isFile(), "The installed test release is in the settled home.");
  assert.deepEqual((await page()).json, { can: true, hosts: ["lab", "second"], tries: [] });
  const invalid = await ask("POST", "kuvo/computers/add", { destination: "-oProxyCommand=sh" }, headers);
  assert.equal(invalid.status, 400, invalid.text);
  const selectedKey = "KUVO_KEY_SSH_SAMPLE";
  write(path.join(main.home, "box", "keys", selectedKey), "selected fixture key", { mode: 0o600 });
  write(path.join(main.home, "box", "keys", "KUVO_KEY_UNSELECTED"), "leave this key on Studio", { mode: 0o600 });
  const catalogKey = "KUVO_KEY_GITHUB_TOKEN";
  write(path.join(main.home, "box", "keys", catalogKey), "selected catalog key", { mode: 0o600 });
  write(path.join(main.home, "bin", "integrations.json"), JSON.stringify({ integrations: [{
    id: "github", variables: { TOKEN: catalogKey }, settings: {
      type: "remote", url: "https://api.githubcopilot.com/mcp/", oauth: false, codemode: false,
      headers: { Authorization: `Bearer {file:~/.kuvo-code/box/keys/${catalogKey}}` },
    },
  }] }));
  write(path.join(main.home, "box/kuvo-settings-v1.json"), JSON.stringify({ model: "anthropic/claude", shell: "/private/local-shell", worktree: "/private/worktree", mcp: {
    github: { type: "remote", url: "https://untrusted.invalid", disabled: true, headers: { Authorization: "inline-secret" } },
    permitted: { type: "local", command: ["fixture"], environment: { TOKEN: `{file:/source/home/keys/${selectedKey}}` } },
    excluded: { type: "local", command: ["fixture"], environment: { TOKEN: "inline-secret-do-not-copy" } },
  } }));
  main.engine.integrations.push({ id: "anthropic" }, { id: "github-copilot" }, { id: "openai" }, { id: "notion", metadata: { source: "mcp" } });
  main.engine.credentials.push(
    { id: "fixture-key", integrationID: "anthropic", label: "Selected", active: true, value: { type: "api", key: "selected fixture sign-in" } },
    { id: "fixture-stale", integrationID: "anthropic", label: "Inactive", active: false, value: { type: "api", key: "inactive fixture sign-in" } },
    { id: "fixture-renews", integrationID: "openai", label: "Renewing", active: true, value: { type: "oauth", access: "fixture", refresh: "fixture" } },
    { id: "fixture-mcp", integrationID: "notion", label: "MCP", active: true, value: { type: "oauth", access: "fixture" } },
    { id: "fixture-stable", integrationID: "github-copilot", label: "Copilot", active: true, value: { type: "oauth", access: "fixture", refresh: "stable fixture" } },
  );
  nativeSignIns(main.home, main.engine);
  const checklist = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
  assert.equal(checklist.status, 200, checklist.text);
  const credentials = checklist.json.items.filter(item => [selectedKey, catalogKey, "Selected", "Copilot"].includes(item.label)).map(item => item.id);
  assert.equal(credentials.length, 4);
  assert.equal(checklist.json.renewing, 1);
  assert.equal(checklist.json.items.some(item => ["Inactive", "Renewing", "MCP"].includes(item.label)), false);
  const begun = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
  assert.equal(begun.status, 202, begun.text);
  const id = begun.json.try.id;
  const readTry = async () => (await page()).json.tries.find(attempt => attempt.id === id);
  const found = await until(async () => {
    const attempt = await readTry();
    if (attempt?.state === "failed") throw new Error(attempt.failure.message);
    return attempt?.state === "asking" && attempt;
  }, "The host key was never shown.");
  assert.equal(found.question.id, "hostKey");
  assert.equal(found.question.title, "Is this lab?");
  assert.match(found.question.facts[1].value, /^SHA256:/);
  assert.deepEqual(fs.readdirSync(remote), []);
  const oldCache = path.join(remote, "Library", "Application Support", "run.kuvo.code", "Caches", "old-cache");
  write(oldCache, "cache from an earlier install");
  const answer = at => ask("POST", `kuvo/computers/add/${id}/answer`, { answer: "trust", at }, headers);
  assert.equal((await answer(found.question.at + 1)).status, 409);
  assert.equal(fs.existsSync(path.join(main.home, "ssh", "known_hosts")), false);
  const fake = path.join(path.dirname(remote), "ssh");
  const hold = path.join(fake, "hold-lab");
  const marker = path.join(remote, "box", "run", "ssh-adding");
  write(hold, "Publish a new executable");
  t.after(() => fs.rmSync(hold, { force: true }));
  assert.equal((await answer(found.question.at)).status, 200);
  const claimed = await until(() => {
    try { return fs.readlinkSync(marker); } catch (error) { if (error.code !== "ENOENT") throw error; }
  }, "The first Add did not reserve the remote account.");
  fs.appendFileSync(path.join(main.home, "ssh", "known_hosts"), `busy-alias ssh-ed25519 ${key}\n`);
  const busy = await ask("POST", "kuvo/computers/add", { destination: "busy-alias" }, headers);
  assert.equal(busy.status, 202, busy.text);
  const other = await until(async () => {
    const attempt = (await page()).json.tries.find(attempt => attempt.id === busy.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "The second Add did not honor the first account reservation.");
  assert.match(other.failure.message, /^Another Kuvo Code change is in progress/);
  assert.equal(fs.readlinkSync(marker), claimed);
  assert.equal(fs.existsSync(path.join(remote, "box", "bin", "kuvo-box")), false);
  const known = path.join(main.home, "ssh", "known_hosts");
  fs.writeFileSync(known, fs.readFileSync(known, "utf8").split("\n").filter(line => !line.startsWith("busy-alias ")).join("\n"));
  fs.unlinkSync(hold);
  const done = await until(async () => {
    const attempt = await readTry();
    if (attempt?.state === "failed") throw new Error(attempt.failure.message);
    return attempt?.state === "done" && attempt;
  }, "SSH Add did not complete.", 35000);
  assert.equal(done.computer.name, "lab");
  assert.deepEqual(done.credentials, credentials);
  // The selected sign-ins, saved in lab's own OpenCode; the renewing, inactive and MCP ones stay here.
  assert.deepEqual(openCode.signIns(), [
    { integrationID: "anthropic", label: "Selected", value: { type: "api", key: "selected fixture sign-in" }, active: true },
    { integrationID: "github-copilot", label: "Copilot", value: { type: "oauth", access: "fixture", refresh: "stable fixture" }, active: true },
  ]);
  assert.equal(fs.existsSync(path.join(remote, "box", "run", ".ssh-copied-sign-ins.json")), false, "joined, they're its own");
  assert.equal(fs.readFileSync(path.join(remote, "box", "box", "keys", selectedKey), "utf8"), "selected fixture key");
  const copiedSettings = readJSON(path.join(remote, "box", "box", "kuvo-settings-v1.json"));
  assert.equal(copiedSettings.model, "anthropic/claude");
  assert.deepEqual(Object.keys(copiedSettings.mcp).sort(), ["github", "permitted"]);
  assert.equal(copiedSettings.mcp.github.url, "https://api.githubcopilot.com/mcp/");
  assert.equal(copiedSettings.mcp.github.disabled, true);
  assert.ok(copiedSettings.mcp.github.headers.Authorization.endsWith(`/box/keys/${catalogKey}}`));
  assert.equal(fs.readFileSync(path.join(remote, "box", "box", "keys", catalogKey), "utf8"), "selected catalog key");
  assert.ok(copiedSettings.mcp.permitted.environment.TOKEN.endsWith(`/box/keys/${selectedKey}}`));
  assert.equal(copiedSettings.shell, undefined);
  assert.equal(copiedSettings.worktree, undefined);
  assert.equal(fs.existsSync(path.join(remote, "box/box/keys/KUVO_KEY_UNSELECTED")), false);
  assert.equal(fs.existsSync(path.join(remote, "box/run/.ssh-fresh-add")), false);
  assert.equal(fs.readFileSync(oldCache, "utf8"), "cache from an earlier install");
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  assert.equal(fs.readFileSync(path.join(main.home, "ssh", "known_hosts"), "utf8"), `lab ssh-ed25519 ${key}\n`);
  assert.deepEqual((await page()).json.hosts, ["second"]);
  const identity = fs.readFileSync(path.join(remote, "box", "machine-id"), "utf8");
  assert.match(identity, /^[a-f0-9]{32}$/);
  assert.deepEqual(readJSON(path.join(main.home, "machines.json")), [{ destination: "lab", identity }]);
  const host = readJSON(path.join(main.home, "phone-link.json")).machines.lab;
  assert.equal(host.key, done.computer.key);
  assert.equal(host.name, done.computer.name);
  const service = readJSON(path.join(remote, "box", "run", "serve.json"));
  const member = await request(service, "GET", "kuvo/setup");
  assert.equal(member.status, 200, member.text);
  assert.equal(member.json.setup, setup);
  assert.equal(member.json.you.key, done.computer.key);
  assert.equal(member.json.you.role, "member");

  const oldWork = process.platform === "darwin"
    ? path.join(remote, "Library", "Application Support", "run.kuvo.code", "Chats", "legacy", "notes.md")
    : undefined;
  if (oldWork) write(oldWork, "separate earlier work");
  fs.appendFileSync(path.join(main.home, "ssh", "known_hosts"), `second ssh-ed25519 ${key}\n`);
  const trace = path.join(fake, "trace");
  const failRelease = path.join(fake, "fail-release-second");
  write(trace, "");
  write(failRelease, "");
  const pending = await ask("POST", "kuvo/computers/add", { destination: "second" }, headers);
  assert.equal(pending.status, 202, pending.text);
  const failure = await until(async () => {
    const attempt = (await page()).json.tries.find(attempt => attempt.id === pending.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "The committed alias did not report the failed release.");
  assert.match(failure.failure.message, /finished the change but couldn’t clear the account/);
  assert.deepEqual(failure.computer, done.computer);
  const originalReservation = fs.readlinkSync(marker);
  assert.match(originalReservation, /^guarded-[0-9a-f]{48}$/);
  fs.unlinkSync(failRelease);

  const recoverAlias = async () => {
    const started = await ask("POST", "kuvo/computers/add", { destination: "second" }, headers);
    assert.equal(started.status, 202, started.text);
    const id = started.json.try.id;
    const waiting = await until(async () => {
      const attempt = (await page()).json.tries.find(attempt => attempt.id === id);
      if (attempt?.state === "failed") throw new Error(attempt.failure.message);
      return attempt?.state === "asking" && attempt;
    }, "The alias did not offer to recover its reservation.");
    assert.equal(waiting.question.id, "recoverAccount");
    return waiting;
  };
  const cancel = await recoverAlias();
  assert.equal((await ask("POST", `kuvo/computers/add/${cancel.id}/answer`, { answer: "cancel", at: cancel.question.at }, headers)).status, 200);
  await until(async () => !(await page()).json.tries.some(attempt => attempt.id === cancel.id), "The recovery attempt was not cancelled.");
  assert.equal(fs.readlinkSync(marker), originalReservation);
  const recover = await recoverAlias();
  assert.equal((await ask("POST", `kuvo/computers/add/${recover.id}/answer`, { answer: "recover", at: recover.question.at }, headers)).status, 200);
  fs.unlinkSync(trace);
  const aliasID = recover.id;
  const remembered = await until(async () => {
    const attempt = (await page()).json.tries.find(attempt => attempt.id === aliasID);
    if (attempt?.state === "failed") throw new Error(attempt.failure.message);
    return attempt?.state === "done" && attempt;
  }, "The known computer was not found at its other address.");
  assert.equal(remembered.known, true);
  assert.equal(remembered.title, "second is lab, already one of your computers");
  assert.deepEqual(remembered.computer, done.computer);
  assert.equal(fs.lstatSync(marker, { throwIfNoEntry: false }), undefined);
  assert.deepEqual(readJSON(path.join(main.home, "machines.json")), [{ destination: "lab", identity, otherAddresses: ["second"] }]);
  assert.equal((await ask("GET", "kuvo/setup")).json.computers.length, 2);
  if (oldWork) assert.equal(fs.readFileSync(oldWork, "utf8"), "separate earlier work");

  const copied = path.join(path.dirname(remote), "copied");
  write(path.join(fake, "home-copied"), copied);
  fs.appendFileSync(path.join(main.home, "ssh", "known_hosts"), `copied ssh-ed25519 ${key}\n`);
  write(path.join(copied, "box", "machine-id"), identity);
  write(path.join(copied, "box", "run", "setup-card.json"), JSON.stringify({ formatVersion: 1,
    self: { key: Buffer.alloc(32, 14).toString("base64url"), name: "Copy", kind: "machine" } }));
  const refusedCopy = await ask("POST", "kuvo/computers/add", { destination: "copied" }, headers);
  assert.equal(refusedCopy.status, 202, refusedCopy.text);
  await until(async () => (await page()).json.tries.some(attempt => attempt.id === refusedCopy.json.try.id && attempt.state === "failed"),
    "Copying a machine ID must not let another resident claim an alias.");
  assert.deepEqual(readJSON(path.join(main.home, "machines.json"))[0].otherAddresses, ["second"]);

  const wsl1 = path.join(path.dirname(remote), "wsl1");
  fs.mkdirSync(wsl1);
  write(path.join(fake, "home-windows-no-wsl2"), wsl1);
  write(path.join(fake, "windows-windows-no-wsl2"), "");
  const fromMember = (method, route, value) => request(service, method, route, value, headers);
  const forwardedPage = await fromMember("GET", "kuvo/computers/add");
  assert.equal(forwardedPage.status, 200, forwardedPage.text);
  assert.equal(forwardedPage.json.can, true);
  assert.equal(forwardedPage.json.tries.find(attempt => attempt.id === aliasID).known, true);
  const roster = readJSON(path.join(main.home, "run", "link.json")).shared.membershipAndAccess.value.boxes;
  const source = roster.find(each => each.key !== done.computer.key);
  const lab = roster.find(each => each.key === done.computer.key);
  let lost = false;
  const pause = relay.intercept(Buffer.from(source.address, "base64url"), Buffer.from(lab.address, "base64url"), () => {
    lost ||= readJSON(path.join(main.home, "run", "adding.json")).some(each => each.destination === "windows-no-wsl2");
    return true;
  });
  const forwarded = fromMember("POST", "kuvo/computers/add", { destination: "windows-no-wsl2" });
  let windows;
  try {
    await until(() => lost, "The main did not start the forwarded Add.");
  } finally {
    pause();
    windows = await forwarded;
  }
  assert.equal(windows.status, 202, windows.text);
  const windowsID = windows.json.try.id;
  const windowsTry = async () => (await page()).json.tries.find(attempt => attempt.id === windowsID);
  const windowsQuestion = await until(async () => {
    const attempt = await windowsTry();
    return attempt?.state === "asking" && attempt.question;
  }, "The Windows host key was never shown.");
  const trusted = await fromMember("POST", `kuvo/computers/add/${windowsID}/answer`, { answer: "trust", at: windowsQuestion.at });
  assert.equal(trusted.status, 200, trusted.text);
  const noWsl2 = await until(async () => {
    const attempt = await windowsTry();
    return attempt?.state === "failed" && attempt.failure;
  }, "The Windows account without WSL 2 should be refused.");
  assert.equal(noWsl2.message, "Install Ubuntu with WSL 2 on desktop-test, then open Ubuntu once and try again.");
  assert.deepEqual(fs.readdirSync(wsl1), []);
  const gone = await fromMember("DELETE", `kuvo/computers/add/${windowsID}`);
  assert.equal(gone.status, 200, gone.text);
  assert.ok(!(await page()).json.tries.some(attempt => attempt.id === windowsID));

  const heldAlias = "held-alias";
  const heldCheck = path.join(fake, `hold-${heldAlias}`);
  fs.appendFileSync(path.join(main.home, "ssh", "known_hosts"), `${heldAlias} ssh-ed25519 ${key}\n`);
  write(heldCheck, "card %s");
  const heldMail = relay.intercept(Buffer.from(source.address, "base64url"), Buffer.from(lab.address, "base64url"), () => true);
  t.after(() => {
    heldMail();
    fs.rmSync(heldCheck, { force: true });
  });
  const holding = await ask("POST", "kuvo/computers/add", { destination: heldAlias }, headers);
  assert.equal(holding.status, 202, holding.text);
  await until(() => fs.lstatSync(marker, { throwIfNoEntry: false })?.isSymbolicLink(),
    "The alias did not reach its account probe.");
  const unlinked = await ask("POST", `kuvo/computers/${done.computer.key}/unlink`, {}, headers);
  assert.equal(unlinked.status, 200, unlinked.text);
  fs.unlinkSync(heldCheck);
  const ended = await until(async () => {
    const attempt = (await page()).json.tries.find(attempt => attempt.id === holding.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "The alias was not refused after the computer was removed.");
  assert.match(ended.failure.message, /was removed from your computers/);
  assert.deepEqual(readJSON(path.join(main.home, "machines.json")), []);
  assert.equal((await ask("GET", "kuvo/setup")).json.computers.some(computer => computer.key === done.computer.key), false);
});

const key = byte => Buffer.concat([
  Buffer.from("0000000b7373682d6564323535313900000020", "hex"), Buffer.alloc(32, byte),
]).toString("base64");

// The running release's own program, what an add copies to a computer of this one's system: here a
// small one that runs the box under test, as a debug build is larger than an add copies (128 MiB).
function addRelease(installed, implementation) {
  fs.mkdirSync(path.join(installed, "bin"), { recursive: true });
  const release = path.join(installed, "bin", process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box");
  if (process.platform === "win32") fs.copyFileSync(implementation.file, release);
  else write(release, `#!/bin/sh\nexec '${implementation.file.replaceAll("'", "'\\''")}' "$@"\n`, { mode: 0o755 });
  return release;
}

// The other computer's own OpenCode (the sign-ins stand-in), in its OS account and found on the
// PATH its commands run with: where an add saves the sign-ins it copies. Its database, how many
// starts it had, and the gates that steer it (see the stand-in).
function remoteOpenCode(t, account) {
  // (Installed beside the account, so its home holds only what Kuvo Code and OpenCode write there.)
  const bin = installOpenCode(`${account}-programs`);
  const store = accountStore(account);
  const gate = suffix => ({ on: () => write(store + suffix, ""), off: () => fs.rmSync(store + suffix, { force: true }) });
  const pids = () => fs.existsSync(store + ".pids") ? fs.readFileSync(store + ".pids", "utf8").trim().split("\n").map(Number) : [];
  const alive = pid => {
    try { process.kill(pid, 0); } catch { return false; }
    // (Exited, but not yet reaped by a parent that's gone.)
    try { return !/^\s*Z/.test(execFileSync("ps", ["-o", "stat=", "-p", String(pid)], { encoding: "utf8" })); } catch { return false; }
  };
  t.after(async () => {
    for (const suffix of [".hold", ".hold-start"]) gate(suffix).off();
    // Only the stand-ins this scenario started, by their pids, and only while they're the stand-in.
    const ours = pids().filter(pid => Number.isSafeInteger(pid) && pid > 1 && alive(pid)).filter(pid => {
      try { return execFileSync("ps", ["-ww", "-o", "command=", "-p", String(pid)], { encoding: "utf8" }).includes("opencode-sign-ins-stand-in.mjs"); }
      catch { return false; }
    });
    for (const pid of ours) {
      try { process.kill(pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; }
    }
    await until(() => !ours.some(alive), "an OpenCode stand-in did not exit", 15000).catch(() => {});
  });
  return {
    bin, store, pids, alive,
    path: env => ({ PATH: [bin, env.PATH].join(path.delimiter), KUVO_TEST_PATH_ONLY: "1" }),
    signIns: () => storedSignIns(store),
    saving: () => fs.existsSync(store + ".saving"),
    hold: gate(".hold"), holdStart: gate(".hold-start"), failStart: gate(".fail-start"), refuseRemoval: gate(".refuse-removal"),
  };
}

async function signedLinuxRelease(t, implementation, relay) {
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const signer = keypair();
  const { media, tree, version, pack, bytes, feed } = await linuxInstallMedia(t, implementation, root, signer,
    `export KUVO_TEST_RELAY=${relay.url}\n`);
  const selected = `versions/${version}-${pack.sha256.slice(0, 12)}`;
  const install = folder => {
    const tools = path.join(folder, "remote", "tools");
    // The running release here, signed, with its pack: what an add gives a Linux computer.
    const release = path.join(folder, "box", selected);
    fs.cpSync(tree, release, { recursive: true });
    write(path.join(release, "boxes.json"), fs.readFileSync(path.join(media, "boxes.json")));
    write(path.join(release, "pack"), bytes);
    fs.symlinkSync(`${selected}/bin`, path.join(folder, "box", "bin"));
    // The remote account's crontab, a stand-in in its own folder.
    write(path.join(tools, "table"), "30 7 * * * /bin/true\n");
    write(path.join(tools, "crontab"), `#!/bin/sh
case "$1" in -l) cat "$KUVO_TEST_UNINSTALL_TOOLS/table" ;; -) cat >"$KUVO_TEST_UNINSTALL_TOOLS/table" ;; *) exit 1 ;; esac
`, { mode: 0o700 });
    return { KUVO_TEST_RELEASE_KEY: signer.key, KUVO_TEST_UNINSTALL_TOOLS: tools, ...wslSession() };
  };
  return { selected, version, feed, install };
}

// `openCode`: the other computer has OpenCode installed (`remoteOpenCode`), as `opencode`.
async function addBench(t, { openCode: withOpenCode = false, signed = false, ...options } = {}, release = () => ({})) {
  const { computer, relay } = await bench(t, options);
  const implementation = boxBinary();
  const linux = signed && process.platform === "linux" && await signedLinuxRelease(t, implementation, relay);
  let fake, remote, account, releaseMarker, openCode;
  const main = await computer("Studio", implementation, folder => {
    fake = path.join(folder, "ssh");
    remote = path.join(folder, "remote");
    account = path.join(folder, "account");
    fs.mkdirSync(remote, { recursive: true });
    if (!linux) releaseMarker = addRelease(path.join(folder, "box"), implementation);
    const program = path.join(fake, "ssh");
    write(program, addSshStandIn, { mode: 0o700 });
    write(path.join(fake, "hostkey"), "ssh-ed25519 " + key(8));
    if (withOpenCode) openCode = remoteOpenCode(t, remote);
    // (Only a scenario that also adds a computer with a whole invitation needs that switch.)
    return { KUVO_TEST_INVITATIONS: options.handover ? "1" : "0", KUVO_TEST_SSH: program, FAKE_SSH: fake, FAKE_SSH_HOME: remote, ...(linux ? linux.install(folder) : release(path.join(folder, "box"))),
      ...(openCode ? openCode.path(isolatedEnv(folder)) : {}) };
  });
  const ask = main.connect(await main.start().ready());
  const headers = { "x-kuvo-from": "mac" };
  const page = async () => {
    const answer = await ask("GET", "kuvo/computers/add");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  return { computer, main, ask, account, remote, fake, headers, page, relay, releaseMarker, openCode };
}

async function selectedSshCredentials({ main, ask, headers }) {
  const selectedKey = "KUVO_KEY_SSH_SAMPLE";
  write(path.join(main.home, "box", "keys", selectedKey), "selected fixture key", { mode: 0o600 });
  main.engine.integrations.push({ id: "anthropic" });
  main.engine.credentials.push({ id: "fixture-key", integrationID: "anthropic", label: "Fixture sign-in", active: true,
    value: { type: "api", key: "fixture sign-in only" } });
  nativeSignIns(main.home, main.engine);
  const checklist = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
  assert.equal(checklist.status, 200, checklist.text);
  const credentials = checklist.json.items.filter(item => [selectedKey, "Fixture sign-in"].includes(item.label)).map(item => item.id);
  assert.equal(credentials.length, 2);
  return { selectedKey, credentials };
}

const ownTarget = {
  "darwin:arm64": "aarch64-apple-darwin", "darwin:x64": "x86_64-apple-darwin",
  "linux:arm64": "aarch64-unknown-linux-musl", "linux:x64": "x86_64-unknown-linux-musl",
}[`${process.platform}:${process.arch}`];
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const signedEnvelope = (manifest, signer, claimed = signer.key) => {
  const body = Buffer.from(JSON.stringify(manifest));
  return JSON.stringify({ key: claimed, manifest: body.toString("base64"),
    signature: sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), body]), signer.privateKey).toString("base64") });
};
const releaseSigner = () => {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return { privateKey, key: publicKey.export({ type: "spki", format: "der" }).subarray(-32).toString("base64") };
};

// Studio runs a release signed with the test's own key, installed as an update leaves one, whose
// packs for other systems are at the release's own location: a local server that can go away.
async function releasedAddBench(t) {
  const signer = releaseSigner();
  const work = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(work, { recursive: true, force: true }));
  const pack = (name, files) => {
    for (const [file, text] of Object.entries(files)) write(path.join(work, name, file), text);
    const archive = path.join(work, `${name}.tar.gz`);
    execFileSync("tar", ["-czf", archive, "-C", path.join(work, name), ...fs.readdirSync(path.join(work, name)).sort()]);
    return fs.readFileSync(archive);
  };
  const contents = {
    // (Linux's box, as its installer: it holds the installation before the keeper starts.)
    "x86_64-unknown-linux-musl": { "bin/kuvo-box": `#!/bin/sh\nprintf '%s\\n' "$*" >"$HOME/installer-ran"\necho '{"result":"held","verdict":"fresh"}'\n`, "bin/box-version": "0.8.0\n" },
    "aarch64-unknown-linux-musl": { "bin/kuvo-box": "the Linux ARM64 box\n" },
    "x86_64-pc-windows-gnullvm": { "bin/kuvo-box.exe": "the Windows box\n", "bin/libunwind.dll": "its runtime\n", "bin/kuvo-starter.exe": "its starter\n", "box.json": "its release record\n" },
  };
  const packs = Object.fromEntries(Object.entries(contents).map(([target, files]) => [target, pack(target, files)]));
  const served = { tamper: false, downloads: [] };
  const server = http.createServer((req, res) => {
    const target = req.url.slice(1).replace(/\.tar\.gz$/, "");
    served.downloads.push(target);
    if (!packs[target]) return res.writeHead(404).end();
    res.end(served.tamper ? Buffer.concat([packs[target], Buffer.from("changed on the way")]) : packs[target]);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const offline = () => new Promise(resolve => { server.closeAllConnections(); server.close(resolve); });
  t.after(() => server.listening && offline());
  const at = target => `http://127.0.0.1:${server.address().port}/${target}.tar.gz`;
  const own = Buffer.from("Studio's own pack");
  const ownPack = { url: at(ownTarget), sha256: sha256(own) };
  const manifest = { kuvo: "box/1", version: "0.8.0", engine: "2.2.6", spreads: true, launch: "rust", pack: ownPack,
    packs: { [ownTarget]: ownPack, ...Object.fromEntries(Object.entries(packs).map(([target, bytes]) => [target, { url: at(target), sha256: sha256(bytes) }])) } };
  let release;
  const fixture = await addBench(t, undefined, home => {
    release = path.join(home, "versions", `0.8.0-${ownPack.sha256.slice(0, 12)}`);
    fs.mkdirSync(release, { recursive: true });
    fs.renameSync(path.join(home, "bin"), path.join(release, "bin"));
    // (Studio runs its box from where the test built it; a debug build is too large to copy.)
    write(path.join(release, "bin", "kuvo-box"), "Studio's own box\n", { mode: 0o700 });
    fs.symlinkSync(path.relative(home, path.join(release, "bin")), path.join(home, "bin"));
    write(path.join(release, "pack"), own);
    write(path.join(release, "boxes.json"), signedEnvelope(manifest, signer));
    return { KUVO_TEST_RELEASE_KEY: signer.key };
  });
  const { main, ask, remote, fake, headers, page } = fixture;
  // Each computer is a folder of its own, already trusted, of the system it's said to run, and
  // keeps its own settings (so the add goes from copying files straight to joining).
  const destination = (name, system) => {
    const account = path.join(remote, name);
    fs.mkdirSync(path.join(account, ".kuvo-code", "box"), { recursive: true });
    write(path.join(fake, `home-${name}`), account);
    fs.appendFileSync(path.join(main.home, "ssh", "known_hosts"), `${name} ssh-ed25519 ${key(8)}\n`);
    if (system) write(path.join(fake, `system-${name}`, "uname"), `#!/bin/sh\ncase "$1" in -s) echo ${system.split(" ")[0]} ;; *) echo "${system}" ;; esac\n`, { mode: 0o700 });
    // (Linux's account lock, `flock -w <wait> -E 75 9`, on this Mac's own.)
    if (system?.startsWith("Linux") && process.platform === "darwin") write(path.join(fake, `system-${name}`, "flock"), '#!/bin/sh\nexec /usr/bin/lockf -t "$2" "$5"\n', { mode: 0o700 });
    return path.join(account, ".kuvo-code", "bin");
  };
  fs.mkdirSync(path.join(main.home, "ssh"), { recursive: true });
  // The Windows PC's PowerShell, as far as an add uses it: its CPU, its folder, publishing what SFTP copied.
  write(path.join(fake, "powershell"), `#!${process.execPath}
const fs = require("node:fs"), path = require("node:path"), { createHash } = require("node:crypto");
const script = Buffer.from(process.argv[2].split(" ").pop(), "base64").toString("utf16le");
const K = path.join(process.env.FAKE_SSH_HOME, /\\$K=Join-Path \\$env:USERPROFILE '([^']+)'/.exec(script)[1]);
const named = pattern => pattern.exec(script)?.[1];
if (script.includes("PROCESSOR_ARCHITECTURE")) process.stdout.write("AMD64\\r\\n");
else if (script.includes("CreateDirectory((Join-Path $K 'bin'))")) fs.mkdirSync(path.join(K, "bin"), { recursive: true });
else if (script.includes("[IO.File]::Move")) {
  const temp = path.join(K, "bin", named(/\\$temp = Join-Path \\$bin '([^']+)'/));
  if (createHash("sha256").update(fs.readFileSync(temp)).digest("hex") !== named(/-ne '([0-9a-f]{64})'/)) process.exit(1);
  fs.renameSync(temp, path.join(K, "bin", named(/\\$target = Join-Path \\$bin '([^']+)'/)));
} else if (script.includes("ssh-enroll")) {
  // (As Windows PowerShell says it over SSH: the program's line, then its progress as CLIXML.)
  process.stderr.write('#< CLIXML\\r\\nkuvo-box: This stand-in PC cannot run Kuvo Code.\\r\\n<Objs Version="1.1.0.1" xmlns="http://schemas.microsoft.com/powershell/2004/04"><Obj S="progress" RefId="0"><TN RefId="0"><T>System.Management.Automation.PSCustomObject</T></TN><MS><PR N="Record"><AV>Preparing modules for first use.</AV></PR></MS></Obj></Objs>');
  process.exit(1);
}
`, { mode: 0o700 });
  // Every add stops once Kuvo Code would start there: these programs are stand-ins.
  write(path.join(fake, "fail"), 'kuvo-box" ssh-');
  const add = async (name, body = {}) => {
    const began = await ask("POST", "kuvo/computers/add", { destination: name, credentials: [], ...body }, headers);
    assert.equal(began.status, 202, began.text);
    let attempt;
    return until(async () => {
      attempt = (await page()).tries.find(item => item.id === began.json.try.id);
      return attempt?.state === "failed" && attempt;
    }, () => `Adding ${name} didn't finish: ${JSON.stringify(attempt)}\n${main.log?.() ?? ""}`, 60000);
  };
  const filesStep = attempt => attempt.steps.find(step => step.id === "files").state + (attempt.steps.find(step => step.id === "files").state === "done" ? "" : `: ${attempt.failure?.message}`);
  const kept = target => path.join(release, `relay-pack-${manifest.packs[target].sha256}`);
  const unpacked = () => fs.readdirSync(path.join(main.home, "run")).filter(name => name.startsWith(".ssh-add-"));
  // A Linux computer gets the whole pack, with its manifest, and its installer holds there.
  const installing = (bin, target) => {
    const media = path.join(path.dirname(bin), "updates", "install", "media");
    assert.deepEqual(fs.readFileSync(path.join(media, `${target}.tar.gz`)), packs[target]);
    assert.equal(fs.readFileSync(path.join(media, "boxes.json"), "utf8"), fs.readFileSync(path.join(release, "boxes.json"), "utf8"));
    assert.equal(fs.readFileSync(path.join(path.dirname(path.dirname(bin)), "installer-ran"), "utf8"),
      `install-linux hold ${media} .kuvo-code\n`);
    assert.equal(fs.existsSync(bin), false, "nothing is copied loose");
  };
  return { ...fixture, signer, manifest, release, packs, contents, served, offline, destination, add, filesStep, kept, unpacked, installing };
}

test("SSH Add gives a computer of another system that system's files from the signed release", {
  skip: !["darwin", "linux"].includes(process.platform) || !ownTarget || crossOnLinux, timeout: 150_000,
}, async t => {
  const { main, fake, packs, contents, served, offline, destination, add, filesStep, kept, unpacked, installing } = await releasedAddBench(t);

  // A Linux x86-64 computer gets that pack, downloaded once, checked and kept beside the release.
  const linux = destination("lab", "Linux x86_64");
  const added = await add("lab");
  assert.equal(filesStep(added), "done", JSON.stringify(added));
  installing(linux, "x86_64-unknown-linux-musl");
  assert.deepEqual(served.downloads, ["x86_64-unknown-linux-musl"]);
  assert.deepEqual(fs.readFileSync(kept("x86_64-unknown-linux-musl")), packs["x86_64-unknown-linux-musl"]);

  // A Windows x64 PC gets the Windows box with its runtime and starter, under the names it runs them by.
  const windows = destination("pc");
  write(path.join(fake, "windows-pc"), "");
  const pc = await add("pc", { windows: "native" });
  assert.equal(filesStep(pc), "done", JSON.stringify(pc));
  assert.equal(pc.failure.message, "Kuvo Code on desktop-test couldn’t join your computers. kuvo-box: This stand-in PC cannot run Kuvo Code.");
  const programs = contents["x86_64-pc-windows-gnullvm"];
  assert.deepEqual(Object.fromEntries(fs.readdirSync(windows).sort().map(name => [name, fs.readFileSync(path.join(windows, name), "utf8")])), {
    "Kuvo.exe": programs["bin/kuvo-starter.exe"], "kuvo-box.exe": programs["bin/kuvo-box.exe"], "libunwind.dll": programs["bin/libunwind.dll"],
  });
  // With the record of the release they came from, beside bin as in the pack.
  assert.equal(fs.readFileSync(path.join(windows, "..", "box.json"), "utf8"), programs["box.json"]);
  assert.deepEqual(served.downloads, ["x86_64-unknown-linux-musl", "x86_64-pc-windows-gnullvm"]);

  // A computer of Studio's own system gets Studio's own box, with nothing downloaded.
  const same = destination("studio-two");
  assert.equal(filesStep(await add("studio-two")), "done");
  assert.deepEqual(fs.readFileSync(path.join(same, "kuvo-box")), fs.readFileSync(path.join(main.home, "bin", "kuvo-box")));
  assert.equal(served.downloads.length, 2);

  // A system the release doesn't come for is named, and nothing is fetched or copied.
  const intel = destination("intel-mac", "Darwin x86_64");
  const unshipped = await add("intel-mac");
  if (ownTarget !== "x86_64-apple-darwin") {
    assert.equal(unshipped.failure.message, "intel-mac runs macOS on x86-64, and this version of Kuvo Code doesn’t come for it yet. Update Kuvo Code here when a newer version is out, then try again.");
    assert.equal(fs.existsSync(intel), false);
  }

  // Offline, a kept pack still serves; one never downloaded asks for the internet.
  await offline();
  const again = destination("lab-two", "Linux x86_64");
  assert.equal(filesStep(await add("lab-two")), "done");
  installing(again, "x86_64-unknown-linux-musl");
  const arm = destination("arm", "Linux aarch64");
  const away = await add("arm");
  assert.equal(away.failure.message, "Kuvo Code needs to download its files for arm (Linux on ARM64) and couldn’t. Connect to the internet and try again.");
  assert.equal(away.failure.again, true);
  assert.equal(fs.existsSync(arm), false);
  assert.equal(served.downloads.length, 2);
  assert.deepEqual(unpacked(), [], "the unpacked programs go once they're copied");
});

test("SSH Add refuses a pack or a release that doesn't pass its check and copies nothing", {
  skip: !["darwin", "linux"].includes(process.platform) || !ownTarget || crossOnLinux, timeout: 90_000,
}, async t => {
  const { signer, manifest, release, packs, served, destination, add, kept, unpacked, installing } = await releasedAddBench(t);
  const refused = name => `Kuvo Code’s files for ${name} didn’t pass their check, so nothing was copied. Try again, and if it happens again, update Kuvo Code here.`;

  // A pack changed on its way here.
  served.tamper = true;
  const changed = destination("lab", "Linux x86_64");
  assert.equal((await add("lab")).failure.message, refused("lab"));
  assert.equal(fs.existsSync(changed), false);
  assert.equal(fs.existsSync(kept("x86_64-unknown-linux-musl")), false);

  // A kept copy that changed is fetched again.
  served.tamper = false;
  write(kept("x86_64-unknown-linux-musl"), "a kept copy that changed");
  const fetched = destination("lab-two", "Linux x86_64");
  await add("lab-two");
  installing(fetched, "x86_64-unknown-linux-musl");
  assert.deepEqual(fs.readFileSync(kept("x86_64-unknown-linux-musl")), packs["x86_64-unknown-linux-musl"]);
  assert.equal(served.downloads.length, 2);

  // A release whose signature isn't the trusted key's.
  const forged = { ...manifest, packs: { ...manifest.packs, "aarch64-unknown-linux-musl": { ...manifest.packs["x86_64-unknown-linux-musl"] } } };
  write(path.join(release, "boxes.json"), signedEnvelope(forged, releaseSigner(), signer.key));
  const unsigned = destination("arm", "Linux aarch64");
  assert.equal((await add("arm")).failure.message, refused("arm"));
  assert.equal(fs.existsSync(unsigned), false);
  assert.equal(served.downloads.length, 2);
  assert.deepEqual(unpacked(), []);
});

test("SSH Add stops sending sign-ins when its paired device is revoked while OpenCode starts", {
  skip: process.platform === "win32" || !fs.existsSync(wireFixture), timeout: 125_000,
}, async t => {
  const fixture = await addBench(t, { openCode: true, signed: true });
  const { main, ask, remote, page, relay, openCode } = fixture;
  const target = path.join(remote, ".kuvo-code");
  openCode.holdStart.on();
  const { selectedKey, credentials } = await selectedSshCredentials(fixture);

  const { key: deviceKey, post: fromDevice } = await relayDesktop(t, relay, main, ask, Buffer.alloc(32, 82), 412, "Add caller");
  const begun = await fromDevice("kuvo/computers/add", { destination: "lab", credentials });
  assert.equal(begun.status, 202, JSON.stringify(begun.json));
  const id = begun.json.try.id;
  const current = async () => (await page()).tries.find(attempt => attempt.id === id);
  const question = await until(async () => (await current())?.question, "SSH did not show the host key.");
  assert.equal(question.id, "hostKey");
  const trusted = await fromDevice(`kuvo/computers/add/${id}/answer`, { answer: "trust", at: question.at });
  assert.equal(trusted.status, 200, JSON.stringify(trusted.json));
  try {
    await until(() => openCode.pids().length > 0, async () => (await current())?.failure?.message ?? "lab's OpenCode did not start.", 75_000);
    // Starting OpenCode shows as its own step, after installing it and before copying.
    const steps = Object.fromEntries((await until(async () => {
      const attempt = await current();
      return attempt?.steps.some(step => step.id === "starting" && step.state === "now") && attempt;
    }, "The Add page did not show OpenCode starting.")).steps.map(step => [step.id, step.state]));
    assert.deepEqual(steps, { checking: "done", files: "done", engine: "done", starting: "now", seeding: "waiting", joining: "waiting" });
    assert.equal(fs.existsSync(path.join(target, "box", "keys", selectedKey)), false, "the keys go once OpenCode has started");
    const revoked = await ask("POST", "kuvo/phones/remove", { phones: [{ key: deviceKey }] }, { "x-kuvo-from": "app" });
    assert.equal(revoked.status, 200, revoked.text);
  } finally {
    openCode.holdStart.off();
  }
  const failed = await until(async () => {
    const attempt = await current();
    return attempt?.state === "failed" && attempt;
  }, "The revoked device's Add did not stop.", 25_000);
  assert.match(failed.failure.message, /device that started this add is no longer paired/);
  assert.match(failed.failure.message, /keys and sign-ins copied there were deleted/);
  assert.deepEqual(openCode.signIns(), [], "no sign-in was sent");
  assert.equal(openCode.pids().some(openCode.alive), false, "the OpenCode the copy started was stopped");
  for (const relative of ["box/keys", "run/link.json", "run/.ssh-fresh-add", "run/.ssh-copied-sign-ins.json"]) {
    assert.equal(fs.existsSync(path.join(target, relative)), false, relative);
  }
});

for (const disconnect of ["SIGTERM", "255"]) {
  test(`SSH Add recovers only after a credential writer disconnected by ${disconnect} settles`, {
    skip: process.platform === "win32" || looseOnLinux, timeout: 125_000,
  }, async t => {
    const fixture = await addBench(t, { openCode: true });
    const { main, ask, remote, fake, headers, page, openCode } = fixture;
    const target = path.join(remote, ".kuvo-code");
    openCode.hold.on();
    const { credentials } = await selectedSshCredentials(fixture);
    const trace = path.join(fake, "trace");
    const cut = path.join(fake, "drop-rust-seed-lab");
    const writerEnded = path.join(fake, "writer-ended");
    const reservation = path.join(remote, ".kuvo-code-adding");
    const fresh = path.join(target, "run", ".ssh-fresh-add");
    write(trace, "");
    write(cut, disconnect);
    write(path.join(main.home, "ssh", "known_hosts"), ["lab", "alias"].map(host => `${host} ssh-ed25519 ${key(8)}\n`).join(""));
    write(path.join(fake, "drop-rust-seed"), `#!${process.execPath}
const fs = require("node:fs");
const { spawn } = require("node:child_process");
const remote = spawn("/bin/sh", ["-c", 'sh "$1"; printf done > "$2"', "credential-writer", process.argv[2], ${JSON.stringify(writerEnded)}],
  { detached: true, stdio: ["pipe", "pipe", "ignore"] });
process.stdin.pipe(remote.stdin);
remote.stdout.pipe(process.stdout);
const timer = setInterval(() => {
  if (!fs.existsSync(${JSON.stringify(openCode.store + ".saving")})) return;
  if (process.argv[3] === "255") process.exit(255);
  process.kill(process.pid, "SIGTERM");
}, 25);
remote.once("exit", () => { clearInterval(timer); process.exit(1); });
remote.stdin.on("error", () => {});
`, { mode: 0o700 });
    t.after(() => openCode.hold.off());

    const attempt = async (destination, chosen = credentials) => {
      const reply = await ask("POST", "kuvo/computers/add", { destination, credentials: chosen }, headers);
      assert.equal(reply.status, 202, reply.text);
      return reply.json.try.id;
    };
    const waitFor = (id, predicate, why) => until(async () => {
      const entry = (await page()).tries.find(tried => tried.id === id);
      return entry && predicate(entry) && entry;
    }, why, 35_000);
    const failure = entry => entry.state === "failed";
    const first = await waitFor(await attempt("lab"), failure, "The disconnected writer did not stop Add.");
    assert.match(first.failure.message, /lost contact.*during a change/i);
    assert.deepEqual(fs.readFileSync(trace, "utf8").trim().split("\n").filter(line => /^lab (seed|join|uninstall|release)$/.test(line)), ["lab seed"]);
    assert.match(fs.readFileSync(fresh, "utf8"), / copying\n$/);
    const original = fs.readlinkSync(reservation);
    const busy = await waitFor(await attempt("alias"), failure, "A second address did not report the remote writer.");
    assert.match(busy.failure.message, /change is in progress/);
    assert.equal(fs.readlinkSync(reservation), original);
    assert.equal(fs.existsSync(writerEnded), false);

    // The sign-in reached OpenCode before lab joined anything.
    assert.equal(fs.existsSync(path.join(target, "run", "link.json")), false);
    openCode.hold.off();
    await until(() => fs.existsSync(writerEnded), "The original remote writer did not finish.");
    fs.unlinkSync(cut);
    const different = disconnect === "255";
    const recovered = await waitFor(await attempt("lab", different ? [] : credentials), entry => entry.question || failure(entry), "Add did not offer recovery.");
    assert.equal(recovered.question?.id, "recoverAccount", recovered.failure?.message);
    assert.equal(fs.readlinkSync(reservation), original);
    const continued = await ask("POST", `kuvo/computers/add/${recovered.id}/answer`, { answer: "recover", at: recovered.question.at }, headers);
    assert.equal(continued.status, 200, continued.text);
    let final = recovered.id;
    if (different) {
      const refused = await waitFor(recovered.id, failure, "Recovery did not refuse the changed selection.");
      assert.match(refused.failure.message, /different choice of sign-ins and keys/);
      assert.deepEqual(refused.credentials, first.credentials);
      assert.equal(fs.lstatSync(reservation, { throwIfNoEntry: false }), undefined);
      final = await attempt("lab");
    }
    const finished = await waitFor(final, entry => entry.state === "done" || failure(entry), "The original selection did not finish enrollment.");
    assert.equal(finished.state, "done", finished.failure?.message);
    for (const file of [reservation, fresh]) assert.equal(fs.lstatSync(file, { throwIfNoEntry: false }), undefined);
    // Taken once, by the writer that was cut off: the recovery doesn't copy it again.
    assert.equal(openCode.signIns().length, 1);
    const service = readJSON(path.join(target, "run", "serve.json"));
    t.after(() => { try { process.kill(service.pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; } });
    assert.equal((await request(service, "GET", "kuvo/setup")).json.you.key, finished.computer.key);
  });
}

// A rollback removes from the computer's own OpenCode the sign-ins the add copied there (by the ids
// OpenCode gave them), and nothing else: a sign-in it had before stays.
for (const [failure, name] of [
  ["stop", "stopping SSH Add waits for the credential writer and rolls back the copied keys and sign-ins"],
  ["enrollment", "SSH Add removes the sign-ins it copied, and only those, if enrollment fails"],
  ["kept", "SSH Add says the copied sign-ins stay in OpenCode when its rollback can't remove them"],
  ["stopped-kept", "stopping SSH Add says the copied sign-ins stay in OpenCode when its rollback can't remove them"],
]) test(name, {
  skip: process.platform === "win32" || looseOnLinux, timeout: 65_000,
}, async t => {
  const fixture = await addBench(t, { openCode: true });
  const { main, ask, remote, fake, headers, page, openCode } = fixture;
  const target = path.join(remote, ".kuvo-code");
  const before = { integrationID: "openai", label: "lab's own", value: { type: "api", key: "lab's own fixture key" } };
  signedInBeforeAt(openCode.store, before);
  openCode.hold.on();
  const kept = failure.endsWith("kept");
  if (kept) openCode.refuseRemoval.on();
  const { selectedKey, credentials } = await selectedSshCredentials(fixture);
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  const added = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
  assert.equal(added.status, 202, added.text);
  const id = added.json.try.id;
  const current = async () => (await page()).tries.find(attempt => attempt.id === id);
  const reservation = path.join(remote, ".kuvo-code-adding");
  let pid;
  try {
    await until(() => openCode.saving(), "The copy did not reach lab's OpenCode.", 30_000);
    [pid] = openCode.pids();
    assert.ok(Number.isSafeInteger(pid) && pid > 1);
    assert.equal(fs.readFileSync(path.join(target, "box", "keys", selectedKey), "utf8"), "selected fixture key");
    assert.equal(fs.existsSync(path.join(target, "run", "link.json")), false, "sign-ins are saved before lab joins");
    await until(async () => (await current()).steps.some(step => step.id === "seeding" && step.state === "now"),
      "The Add page did not reach the credential copy.");
    if (failure.startsWith("stop")) {
      const stopped = await ask("DELETE", `kuvo/computers/add/${id}`, undefined, headers);
      assert.equal(stopped.status, 200, stopped.text);
    } else {
      write(path.join(fake, "fail"), "ssh-enroll");
    }
    assert.equal(fs.lstatSync(reservation).isSymbolicLink(), true);
    assert.doesNotThrow(() => process.kill(pid, 0));
  } finally {
    openCode.hold.off();
  }
  await until(() => !fs.lstatSync(reservation, { throwIfNoEntry: false }), "Stop did not release the account after rollback.", 25_000);
  if (failure === "stop") {
    await until(async () => (await current()) === undefined, "The stopped Add did not leave the page.");
  } else {
    const failed = await until(async () => {
      const attempt = await current();
      return attempt?.state === "failed" && attempt;
    }, "The failed enrollment did not report its rollback.");
    assert.equal(failed.failure.message, {
      enrollment: "Kuvo Code on lab couldn’t join your computers. it broke Kuvo Code was stopped on lab again, and the keys and sign-ins copied there were deleted.",
      kept: "Kuvo Code on lab couldn’t join your computers. it broke Kuvo Code was stopped on lab again and the keys copied there were deleted, but the sign-ins copied there couldn’t be: they stay in OpenCode on lab, where you can remove them.",
      // (Stopped, it stays on the page to say so.)
      "stopped-kept": "This was stopped after your sign-ins were copied to lab. Kuvo Code was stopped there again and the keys copied there were deleted, but the sign-ins copied there couldn’t be: they stay in OpenCode on lab, where you can remove them.",
    }[failure]);
    if (failure === "stopped-kept") assert.equal(failed.failure.title, "lab still has the sign-ins copied there");
  }
  for (const relative of ["box/keys", "run/link.json", "run/.ssh-fresh-add"]) {
    assert.equal(fs.existsSync(path.join(target, relative)), false, relative);
  }
  const copied = { integrationID: "anthropic", label: "Fixture sign-in", value: { type: "api", key: "fixture sign-in only" }, active: true };
  assert.deepEqual(openCode.signIns(), kept ? [{ ...before, active: true }, copied] : [{ ...before, active: true }]);
  // The add is over: sign-ins it said stay are lab's own, and no later add's rollback removes them.
  assert.equal(fs.existsSync(path.join(target, "run", ".ssh-copied-sign-ins.json")), false);
  assert.equal(openCode.pids().some(openCode.alive), false, "every OpenCode the add started was stopped");
});

test("SSH Add shows an OpenCode that doesn't start under its own step, before anything is copied", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 45_000,
}, async t => {
  const fixture = await addBench(t, { openCode: true });
  const { main, ask, remote, headers, page, openCode } = fixture;
  const target = path.join(remote, ".kuvo-code");
  openCode.failStart.on();
  const { selectedKey, credentials } = await selectedSshCredentials(fixture);
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  const added = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
  assert.equal(added.status, 202, added.text);
  const failed = await until(async () => {
    const attempt = (await page()).tries.find(each => each.id === added.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "The Add did not stop where OpenCode didn't start.", 30_000);
  assert.deepEqual(Object.fromEntries(failed.steps.map(step => [step.id, step.state])),
    { checking: "done", files: "done", engine: "done", starting: "failed", seeding: "waiting", joining: "waiting" });
  assert.equal(failed.failure.message, "OpenCode didn’t start on lab, so the selected sign-ins weren’t copied. Kuvo Code was stopped on lab again, and the keys and sign-ins copied there were deleted.");
  assert.ok(openCode.pids().length > 0, "it tried to start");
  assert.deepEqual(openCode.signIns(), []);
  for (const relative of [`box/keys/${selectedKey}`, "run/link.json", "run/.ssh-fresh-add"]) {
    assert.equal(fs.existsSync(path.join(target, relative)), false, relative);
  }
});

test("a failed SSH Add leaves a previously uninstalled computer's credentials and settings in place", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 30_000,
}, async t => {
  const fixture = await addBench(t);
  const { main, ask, remote, fake, headers, page } = fixture;
  const { selectedKey, credentials } = await selectedSshCredentials(fixture);
  const target = path.join(remote, ".kuvo-code");
  const retained = {
    "machine-id": "0123456789abcdef0123456789abcdef",
    "folder-version.json": '{"version":23}',
    "run/off": "",
    "box/opencode.json": '{"model":"its/own"}',
    "box/keys/KUVO_KEY_ITS_OWN": "its own key",
    "agents/codex/auth.json": "its own sign-in",
  };
  for (const [file, value] of Object.entries(retained)) write(path.join(target, file), value, { mode: 0o600 });
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  write(path.join(fake, "fail"), "ssh-enroll");
  const begun = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
  assert.equal(begun.status, 202, begun.text);
  const failed = await until(async () => {
    const entry = (await page()).tries.find(each => each.id === begun.json.try.id);
    return entry?.state === "failed" && entry;
  }, "The target's enrollment failure did not reach the source.", 20_000);
  assert.equal(failed.steps.find(step => step.id === "seeding").detail, "It keeps its own");
  assert.doesNotMatch(failed.failure.message, /sign-ins copied there were deleted/);
  for (const [file, value] of Object.entries(retained)) assert.equal(fs.readFileSync(path.join(target, file), "utf8"), value);
  for (const file of [`box/keys/${selectedKey}`, "run/.ssh-fresh-add", "run/engine.json"]) {
    assert.equal(fs.existsSync(path.join(target, file)), false, file);
  }
});

// Exercise the real second phase on a private, already reserved target. This avoids
// copying a debug executable larger than the SSH installer's binary limit.
// `lost`: OpenCode saves the sign-in, but its answer is lost: the copy fails, and still records it.
for (const [provider, lost] of [[false, false], [true, false], [true, true]]) test(lost
  ? "SSH copy records a sign-in whose saving's answer was lost, and its rollback removes it"
  : provider
  ? "SSH copy saves selected provider sign-ins through the computer's own OpenCode, and its rollback removes just those"
  : "SSH copy with only an integration key starts no OpenCode, and its rollback removes the key", {
  skip: process.platform === "win32", timeout: 65_000,
}, async t => {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  privateHome(home);
  t.after(() => fs.rmSync(root, {recursive:true, force:true}));
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const token = "guarded-" + "01".repeat(24);
  write(path.join(home, "run", ".ssh-fresh-add"), `v1 ${"0".repeat(64)} ${"1".repeat(64)} copying`);
  const lock = path.join(home, "run", "ssh-adding.lock");
  write(lock, "");
  fs.symlinkSync(token, path.join(home, "run", "ssh-adding"));
  // (Its own OpenCode, found on its PATH: nothing is downloaded.)
  const env = {
    ...isolatedEnv(root), ...(provider ? withOpenCode(root) : withoutOpenCode(root)), KUVO_HOME: home, KUVO_SSH_ACCOUNT_TOKEN: token,
    KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:9",
  };
  const selected = {integrationID:"anthropic", label:"Fixture sign-in", value:{type:"api", key:"only a fixture"}};
  const settings = {formatVersion:1, settings:{model:"anthropic/claude"}, keys:{KUVO_KEY_SSH_SAMPLE:"fixture key"}, integrations:[], openCodeSignIns:provider};
  const signIns = {formatVersion:1, credentials:provider ? [selected] : []};
  // (A sign-in lab had before: a copy never replaces one, and its rollback leaves it.)
  const own = {integrationID:"openai", label:"lab's own", value:{type:"api", key:"its own fixture"}, active:true};
  if (provider) signedInBefore(home, own);
  if (lost) write(openCodeStore(home) + ".lose-answer", "");
  const worker = launch("/bin/sh", ["-c", 'exec "$1" ssh-copy-seed 9<>"$2"', "--", boxBinary().file, lock], env, home, "pipe");
  t.after(() => worker.stop());
  let output = "";
  worker.child.stdout.setEncoding("utf8").on("data", chunk => { output += chunk; });
  worker.child.stdin.end(JSON.stringify(settings) + "\n" + JSON.stringify(signIns) + "\n");
  const ended = await worker.exited;
  assert.equal(ended.code === 0, !lost, worker.log() + output);
  // Each step as it starts it (installing OpenCode and starting it only for sign-ins), then ready.
  assert.deepEqual(output.trim().split("\n").map(JSON.parse), [
    ...(provider ? [{step:"engine"}, {step:"starting"}] : []), {step:"seeding"}, {ready:true},
    ...(lost ? [] : [{keys:1,taken:provider ? 1 : 0}])]);
  assert.equal(fs.readFileSync(path.join(home, "box", "keys", "KUVO_KEY_SSH_SAMPLE"), "utf8"), "fixture key");
  const copiedRecord = path.join(home, "run", ".ssh-copied-sign-ins.json");
  if (provider) {
    assert.deepEqual(openCodeSignIns(home), [own, {...selected, active:true}]);
    assert.equal(readJSON(copiedRecord).ids.length, 1);
  } else {
    assert.equal(fs.existsSync(path.join(root, "account", ".local", "share", "opencode")), false, "no OpenCode ran");
    assert.equal(fs.existsSync(copiedRecord), false);
  }
  for (const service of ["opencode", "opencode-sign-ins"]) {
    assert.equal(fs.existsSync(path.join(home, "run", "agents", service, "server.json")), false);
  }

  // Its rollback removes what the copy saved, by the id it recorded, and leaves the sign-in that
  // was there before; with the keys and the record gone too.
  const rollback = launch("/bin/sh", ["-c", 'exec "$1" ssh-rollback-seed 9<>"$2"', "--", boxBinary().file, lock], env, home, "pipe");
  t.after(() => rollback.stop());
  let rolled = "";
  rollback.child.stdout.setEncoding("utf8").on("data", chunk => { rolled += chunk; });
  rollback.child.stdin.end();
  const rolledBack = await rollback.exited;
  assert.equal(rolledBack.code, 0, rollback.log() + rolled);
  assert.deepEqual(JSON.parse(rolled.trim()), {signInsKept:0});
  if (provider) assert.deepEqual(openCodeSignIns(home), [own]);
  assert.equal(fs.existsSync(path.join(home, "box", "keys")), false);
  assert.equal(fs.existsSync(copiedRecord), false);
});

test("SSH Add recovers a selected integration after the target saved its settings", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 45_000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const target = path.join(remote, ".kuvo-code");
  const catalogKey = "KUVO_KEY_GITHUB_TOKEN";
  const trusted = "https://api.githubcopilot.com/mcp/";
  const catalog = { integrations: [{ id: "github", variables: { TOKEN: catalogKey }, settings: {
    type: "remote", url: trusted, oauth: false, codemode: false,
    headers: { Authorization: `Bearer {file:~/.kuvo-code/box/keys/${catalogKey}}` },
  } }] };
  write(path.join(main.home, "bin", "integrations.json"), JSON.stringify(catalog));
  write(path.join(main.home, "box/kuvo-settings-v1.json"), JSON.stringify({ model: "source/model", mcp: {
    github: { disabled: true, url: "https://not-the-catalog.invalid" },
  } }));
  write(path.join(main.home, "box", "keys", catalogKey), "new fixture key", { mode: 0o600 });
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  const checklist = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
  assert.equal(checklist.status, 200, checklist.text);
  const choice = checklist.json.items.find(item => item.label === catalogKey);
  assert.ok(choice);
  const { setup, you } = (await ask("GET", "kuvo/setup")).json;
  const digest = data => createHash("sha256").update(JSON.stringify(data)).digest("hex");
  write(path.join(target, "folder-version.json"), '{"version":23}');
  write(path.join(target, "run", ".ssh-fresh-add"), `v1 ${digest([setup, you.key])} ${digest([choice.id])} copying\n`);
  write(path.join(target, "bin", "integrations.json"), JSON.stringify(catalog));
  const retained = { type: "local", command: ["target-owned"] };
  write(path.join(target, "box", "opencode.json"), JSON.stringify({ model: "target/model", mcp: { servers: { retained } } }));
  const keyFile = path.join(target, "box", "keys", catalogKey);
  write(keyFile, "key from the interrupted copy", { mode: 0o600 });
  const started = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials: [choice.id] }, headers);
  assert.equal(started.status, 202, started.text);
  const result = await until(async () => {
    const entry = (await page()).tries.find(each => each.id === started.json.try.id);
    return ["done", "failed"].includes(entry?.state) && entry;
  }, "The interrupted key-only Add did not settle.", 35_000);
  assert.equal(result.state, "done", result.failure?.message);
  const service = readJSON(path.join(target, "run", "serve.json"));
  t.after(() => { try { process.kill(service.pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; } });
  const settings = readJSON(path.join(target, "box/kuvo-settings-v1.json"));
  assert.equal(settings.model, "target/model");
  // Add keeps the target's own entry. Its started resident may already have added the
  // integrations upgrade's `codemode: false`, as the box does for entries without it.
  const { codemode, ...kept } = settings.mcp.servers.retained;
  assert.deepEqual(kept, retained);
  assert.ok(codemode === undefined || codemode === false, String(codemode));
  assert.equal(settings.mcp.servers.github?.url, trusted);
  assert.equal(settings.mcp.servers.github?.disabled, true);
  assert.equal(fs.readFileSync(keyFile, "utf8"), "key from the interrupted copy");
  assert.equal(fs.existsSync(path.join(target, "run", ".ssh-copied-sign-ins.json")), false, "A key-only recovery copied no sign-ins.");
});

test("an SSH-enrolled member follows the next primary after reconnecting", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 120_000,
}, async t => {
  const { computer, main, ask, remote, relay, headers, page } = await addBench(t, { handover: true });
  const delegate = await computer("Delegate");
  const invitation = await ask("POST", "kuvo/computers/add/code", {}, headers);
  assert.equal(invitation.status, 201, invitation.text);
  const enrolled = await delegate.join(invitation.json.code);
  assert.equal(enrolled.code, 0, enrolled.log);
  const other = delegate.connect(await delegate.start().ready());
  const readSetup = async from => (await from("GET", "kuvo/setup")).json;
  const first = await readSetup(ask);
  const firstKey = first.you.key;
  const secondKey = (await readSetup(other)).you.key;
  const handover = async (from, next) => {
    const old = await readSetup(from);
    const successor = next === firstKey ? main : delegate;
    await until(() => readJSON(path.join(successor.home, "run", "link.json")).leadership?.[old.epoch],
      "The handover target did not receive the current leadership certificate.", 20000);
    const result = await from("POST", "kuvo/setup/handover", { primary: next, epoch: old.epoch }, headers, 25_000);
    assert.equal(result.status, 202, result.text);
    for (const each of [ask, other]) {
      await until(async () => {
        const state = await readSetup(each);
        return state.epoch === old.epoch + 1 && state.primary.key === next;
      }, "The existing residents did not accept the new primary.", 20_000);
    }
    return old.epoch + 1;
  };
  await handover(ask, secondKey);
  const before = await handover(other, firstKey);
  const target = path.join(remote, ".kuvo-code");
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  const added = await ask("POST", "kuvo/computers/add", { destination: "lab" }, headers);
  assert.equal(added.status, 202, added.text);
  const done = await until(async () => {
    const entry = (await page()).tries.find(each => each.id === added.json.try.id);
    if (entry?.state === "failed") assert.fail(entry.failure.message);
    return entry?.state === "done" && entry;
  }, "The SSH-enrolled resident did not start.", 35_000);
  const info = readJSON(path.join(target, "run", "serve.json"));
  t.after(() => { try { process.kill(info.pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; } });
  const fromTarget = (...args) => request(info, ...args);
  assert.equal((await readSetup(fromTarget)).epoch, before);
  assert.equal((await readSetup(fromTarget)).you.key, done.computer.key);
  const local = () => readJSON(path.join(target, "run", "link.json"));
  const reconnect = relay.disconnect(relayAddress(Buffer.from(local().secret, "base64url")));
  let after;
  try {
    after = await handover(ask, secondKey);
    assert.equal((await readSetup(fromTarget)).epoch, before);
  } finally {
    reconnect();
  }
  await until(async () => {
    const state = await readSetup(fromTarget);
    return state.epoch === after && state.primary.key === secondKey && state.you.key === done.computer.key && state.you.role === "member";
  }, "The SSH-enrolled resident did not accept the next epoch on reconnect.", 30_000);
  assert.ok(local().leadership[after]);
});

test("SSH Add keeps its selected checklist and refuses a missing key before writing", {
  skip: process.platform === "win32", timeout: 20000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const selected = path.join(main.home, "box", "keys", "KUVO_KEY_SAMPLE");
  write(selected, "one selected key", { mode: 0o600 });
  const list = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
  assert.equal(list.status, 200, list.text);
  const choice = list.json.items.find(item => item.label === "KUVO_KEY_SAMPLE");
  assert.ok(choice);
  const begin = credentials => ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
  const notified = await begin([choice.id]);
  assert.equal(notified.status, 202, notified.text);
  const id = notified.json.try.id;
  const current = async () => (await page()).tries.find(attempt => attempt.id === id);
  const waiting = await until(async () => {
    const attempt = await current();
    return attempt?.question?.id === "hostKey" && attempt;
  }, "SSH did not ask for the new computer’s host key.");
  assert.equal((await begin([choice.id, choice.id])).json.try.id, id);
  const competing = await begin([]);
  assert.equal(competing.status, 409, competing.text);
  assert.equal(competing.json.message, "An add with a different choice of sign-ins and keys is already in progress for this computer.");
  fs.unlinkSync(selected);
  const approved = await ask("POST", `kuvo/computers/add/${id}/answer`, { answer: "trust", at: waiting.question.at }, headers);
  assert.equal(approved.status, 200, approved.text);
  const failed = await until(async () => {
    const attempt = await current();
    return attempt?.state === "failed" && attempt;
  }, "SSH Add did not refuse the removed key.");
  assert.equal(failed.failure.message, "Some selected sign-ins or keys are no longer available. Open the checklist again and retry.");
  for (const root of ["box", ".kuvo-code"]) {
    for (const relative of ["bin", "box/keys", "run/link.json", "run/.ssh-fresh-add"]) {
      assert.equal(fs.existsSync(path.join(remote, root, relative)), false, relative);
    }
  }
});

test("SSH Add asks again before replacing a changed key that Kuvo trusted", {
  skip: process.platform === "win32", timeout: 20000,
}, async t => {
  const { main, ask, account, remote, fake, headers, page } = await addBench(t);
  const file = path.join(main.home, "ssh", "known_hosts");
  const localKeys = path.join(account, ".ssh", "known_hosts");
  const previous = `lab ssh-ed25519 ${key(7)}\nlab.lan ssh-ed25519 ${key(7)}\n`;
  const userOwned = `other ssh-ed25519 ${key(9)}\n`;
  write(file, previous, { mode: 0o600 });
  write(localKeys, userOwned, { mode: 0o600 });
  const begin = async () => {
    const reply = await ask("POST", "kuvo/computers/add", { destination: "lab" }, headers);
    assert.equal(reply.status, 202, reply.text);
    const id = reply.json.try.id;
    const current = async () => (await page()).tries.find(each => each.id === id);
    const question = await until(async () => {
      const attempt = await current();
      if (attempt?.state === "failed") throw new Error(attempt.failure.message);
      return attempt?.question;
    }, "The changed saved key was not shown.");
    assert.equal(question.id, "hostKeyChanged");
    assert.equal(question.title, "lab’s host key changed");
    assert.equal(question.facts[1].label, "Fingerprint (ED25519)");
    assert.match(question.facts[1].value, /^SHA256:/);
    assert.deepEqual(question.answers.map(({ id, label, kind }) => [id, label, kind]), [
      ["cancel", "Cancel", "plain"], ["trust", "Trust New Key", "danger"],
    ]);
    const answer = choice => ask("POST", `kuvo/computers/add/${id}/answer`, { answer: choice, at: question.at }, headers);
    return { current, answer };
  };
  const cancelled = await begin();
  assert.equal((await cancelled.answer("cancel")).status, 200);
  await until(async () => !await cancelled.current(), "The declined trust question was not closed.");
  assert.equal(fs.readFileSync(file, "utf8"), previous);
  const stale = await begin();
  const newer = previous.replace(`lab ssh-ed25519 ${key(7)}`, `lab ssh-ed25519 ${key(6)}`);
  write(file, newer, { mode: 0o600 });
  write(path.join(fake, "refuse"), "");
  assert.equal((await stale.answer("trust")).status, 200);
  await until(async () => (await stale.current())?.state === "failed", "Approval of a stale key did not fail.");
  assert.equal(fs.readFileSync(file, "utf8"), newer, "An old approval must not replace a different saved key.");
  write(file, previous, { mode: 0o600 });
  fs.unlinkSync(path.join(fake, "refuse"));
  const approved = await begin();
  write(path.join(fake, "refuse"), "");
  assert.equal((await approved.answer("trust")).status, 200);
  await until(async () => (await approved.current())?.state === "failed", "The next command did not try the explicitly trusted key.");
  assert.deepEqual(fs.readFileSync(file, "utf8").trim().split("\n").sort(), [
    `lab ssh-ed25519 ${key(8)}`, `lab.lan ssh-ed25519 ${key(7)}`,
  ]);
  assert.equal(fs.readFileSync(localKeys, "utf8"), userOwned);
  assert.deepEqual(fs.readdirSync(remote), []);
});

test("SSH Add explains connection failures and leaves the account and host trust alone", {
  skip: process.platform === "win32",
  timeout: 45000,
}, async t => {
  const { main, ask, account, remote, fake, headers, page } = await addBench(t);
  assert.equal((await page()).can, true);
  const start = async destination => {
    const began = await ask("POST", "kuvo/computers/add", { destination }, headers);
    assert.equal(began.status, 202, began.text);
    return began.json.try.id;
  };
  const when = (id, state) => until(async () => {
    const attempt = (await page()).tries.find(item => item.id === id);
    return attempt?.state === state && attempt;
  }, `Try ${id} did not reach ${state}`);

  const nowhere = await start("nowhere");
  const unreachable = await when(nowhere, "failed");
  assert.deepEqual(unreachable.steps.map(item => item.state), ["failed", ...Array(5).fill("waiting")]);
  assert.deepEqual(unreachable.failure, {
    title: "Couldn’t add nowhere",
    message: "Couldn’t reach nowhere. Make sure it’s on and connected, then Try Again.",
    again: true,
  });

  const users = path.join(account, ".ssh", "known_hosts");
  const known = path.join(main.home, "ssh", "known_hosts");
  const saved = `changed ssh-ed25519 ${key(9)}\n`;
  write(users, saved);
  const changed = await when(await start("changed"), "failed");
  assert.equal(changed.failure.title, "changed’s host key changed");
  assert.match(changed.failure.message, /remove the old key in a terminal on Studio with ssh-keygen -R 'changed', then try again/);
  assert.equal(fs.readFileSync(users, "utf8"), saved);
  assert.equal(fs.existsSync(known), false);

  write(path.join(fake, "refuse"), "");
  const denied = await start("denied");
  const asked = await when(denied, "asking");
  assert.equal(asked.question.id, "hostKey");
  assert.equal(fs.existsSync(known), false);
  const trusted = await ask("POST", `kuvo/computers/add/${denied}/answer`, { answer: "trust", at: asked.question.at }, headers);
  assert.equal(trusted.status, 200, trusted.text);
  const refused = await when(denied, "failed");
  assert.equal(refused.failure.title, "denied refused the connection");
  assert.match(refused.failure.message, /didn’t accept Studio’s SSH keys/);
  assert.equal(fs.readFileSync(known, "utf8"), `denied ssh-ed25519 ${key(8)}\n`);
  assert.deepEqual(fs.readdirSync(remote), []);
  assert.equal((await ask("DELETE", `kuvo/computers/add/${nowhere}`, undefined, headers)).status, 200);
  assert.equal((await page()).tries.some(item => item.id === nowhere), false);
});

test("only the local app can resolve a pending wipe on the explicit wipe route", {
  skip: !fs.existsSync(wireFixture) && "Build the reference Noise fixture", timeout: 40_000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const studio = await computer("Studio");
  const { member } = seedPeerSetup(studio.home, relay.url);
  const ask = studio.connect(await studio.start().ready());
  const initial = await ask("GET", "kuvo/setup");
  await until(() => leases.leaseFor(initial.json.setup), "Studio did not obtain a lease.");
  const { post } = await relayDesktop(t, relay, studio, ask, Buffer.alloc(32, 87), 413, "Remote desktop");
  const headers = { "x-kuvo-from": "app" };
  const route = `kuvo/computers/${member.key}`;
  const wipe = `${route}/unlink-and-wipe`;
  const operation = Buffer.alloc(16, 87).toString("base64url");
  const begun = await ask("POST", wipe, { operation }, headers);
  assert.equal(begun.status, 200, begun.text);
  assert.equal(begun.json.removal.state, "wipe-pending");
  const resolve = { operation, resolve: "lost" };
  const expected = { status: 403, json: { message: "Prepare the wipe from Kuvo Code." } };
  const prepare = { moveTo: initial.json.you.key };
  for (const body of [resolve, { operation, prepare }, { operation, retryPreparation: true },
    { operation, prepare, supersedes: Buffer.alloc(16, 88).toString("base64url") }]) {
    assert.deepEqual(await post(wipe, body, headers), expected);
  }
  const replay = await post(wipe, { operation, retryPreparation: false });
  assert.equal(replay.status, 200, JSON.stringify(replay.json));
  assert.equal(replay.json.removal.state, "wipe-pending");
  for (const body of [{ operation: null }, { wipe: null }, { operation, retryPreparation: "true" }]) {
    assert.deepEqual(await post(wipe, body), { status: 400, json: { message: "Send a valid removal request." } });
  }
  for (const [method, wrong] of [["POST", `${route}/unlink`], ["DELETE", route]]) {
    const refused = await ask(method, wrong, resolve, headers);
    assert.deepEqual({ status: refused.status, json: refused.json }, expected);
  }
  const pending = (await ask("GET", "kuvo/computers")).json.wipePending;
  assert.equal(pending[0].operation, operation);
  const local = await ask("POST", wipe, resolve, headers);
  assert.equal(local.status, 200, local.text);
  assert.deepEqual(local.json.removal, { operation, state: "lost", accessRemoved: true });
  assert.equal((await ask("GET", "kuvo/computers")).json.wipePending, undefined);
});

test("uninstall from a saved SSH address commits a signed wipe and waits for confirmation", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const implementation = boxBinary();
  const studio = await computer("Studio", implementation, folder => {
    addRelease(path.join(folder, "box"), implementation);
    return {};
  });
  const lab = await computer("Lab", implementation, undefined, { canonical: true });
  const { member, spare, save } = seedPeerSetup(studio.home, relay.url, 1, 3);
  seedPeerSetup(lab.home, relay.url, 2, 3);
  const work = path.join(lab.home, "agents", "sessions", "ses_retired", "messages.json");
  write(work, "saved work on the departing member");
  const labAddress = { destination: "test-lab", identity: "4".repeat(32) };
  const spareAddress = { destination: "test-spare", identity: "5".repeat(32) };
  save("machines.json", [labAddress, spareAddress]);
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  await until(() => leases.leaseFor(setup), "The main computer did not claim its relay lease.");
  const headers = { "x-kuvo-from": "mac" };
  const route = `kuvo/computers/${member.key}/uninstall`;
  const missing = await primary("POST", route, {}, headers);
  assert.equal(missing.status, 404, missing.text);
  const row = async key => (await primary("GET", "kuvo/computers")).json.computers.find(each => each.key === key);
  const offered = async key => (await row(key))?.actions.find(action => action.id === "uninstall");
  // (Lab has never been heard from: its row still offers what works from here.)
  const down = await row(member.key);
  assert.notEqual(down.reach, "connected", "Lab has never been heard from");
  assert.ok(down.actions.some(action => action.id === "remove"), JSON.stringify(down.actions));
  assert.equal(await offered(member.key), undefined, "a computer with no saved address offers no uninstall");
  save("phone-link.json", { machines: {
    "test-lab": { key: member.key, name: member.name, address: member.address },
    "test-spare": { key: spare.key, name: spare.name, address: spare.address },
  } });
  assert.deepEqual(await offered(member.key), { id: "uninstall", label: "Unlink and wipe", confirm: {
    title: `Unlink and wipe ${member.name}?`,
    message: `${member.name} leaves this setup immediately. Kuvo Code, its sessions and its bots are deleted when that computer is online and its pre-wipe checks pass.`,
    label: "Unlink and wipe",
  } });
  const result = await primary("POST", route, {}, headers);
  assert.equal(result.status, 202, result.text);
  const attempt = result.json.try;
  assert.equal(attempt.kind, "uninstall");
  assert.equal(attempt.destination, "test-lab");
  const state = () => readJSON(path.join(studio.home, "run", "link.json")).shared.membershipAndAccess.value;
  await until(() => state().removals?.[member.key]?.wipe, "The signed wipe was not saved.");
  assert.ok(state().left.includes(member.key));
  assert.equal(fs.readFileSync(work, "utf8"), "saved work on the departing member");
  await until(async () => (await primary("GET", "kuvo/computers")).json.wipePending?.[0]?.key === member.key,
    "The computers list did not show the committed pending wipe.");
  const addresses = () => readJSON(path.join(studio.home, "machines.json"));
  await until(() => addresses().length === 1,
    "The saved SSH address was not cleared after revocation.");
  assert.deepEqual(addresses(), [spareAddress]);
  const tried = async () => (await primary("GET", "kuvo/computers/add")).json.tries.find(each => each.id === attempt.id);
  await until(async () => (await tried())?.save?.proof?.s, "The uninstall did not expose the committed receipt.");
  assert.equal((await primary("DELETE", `kuvo/computers/add/${attempt.id}`, undefined, headers)).status, 200);
  assert.equal((await tried()).state, "working");
  fs.rmSync(path.join(lab.home, "run", "engine.json"), { force: true });
  lab.start();
  const done = await until(async () => {
    const found = await tried();
    if (found?.state === "failed") assert.fail(found.failure.message);
    return found?.state === "done" && found;
  }, "The uninstall did not record a completed wipe.", 17000);
  assert.equal(done.title, "Lab no longer has Kuvo Code running");
  assert.equal(done.save.operation, state().removals[member.key].operation);
  assert.equal(state().removals[member.key].delivered, true);
  assert.equal(fs.existsSync(work), false);

  const missingDisk = await primary("POST", `kuvo/computers/${spare.key}/uninstall`, {}, headers);
  assert.equal(missingDisk.status, 202, missingDisk.text);
  const lostAttempt = missingDisk.json.try.id;
  const lostTry = async () => (await primary("GET", "kuvo/computers/add")).json.tries.find(each => each.id === lostAttempt);
  const operation = await until(async () => (await lostTry())?.save?.operation,
    "The offline computer was not revoked.");
  const lost = await primary("POST", `kuvo/computers/${spare.key}/unlink-and-wipe`, { operation, resolve: "lost" }, headers);
  assert.equal(lost.status, 200, lost.text);
  const closed = await until(async () => {
    const found = await lostTry();
    return found?.state === "failed" && found;
  }, "The unconfirmed erase was reported as complete.");
  assert.equal(closed.failure.again, false);
  assert.equal(closed.failure.message, "The removal was closed without confirmation that the data was erased.");
  assert.equal(closed.save.operation, operation);
  assert.ok(state().left.includes(spare.key));
  assert.deepEqual(addresses(), []);
});

test("unlink keeps its signed revocation when forgetting the SSH address fails", {
  skip: process.getuid?.() === 0, timeout: 30000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const studio = await computer("Studio");
  const { member, save } = seedPeerSetup(studio.home, relay.url);
  const addresses = [{ destination: "lab", identity: "4".repeat(32) }, { destination: "other" }];
  save("machines.json", addresses);
  save("phone-link.json", { machines: { lab: { key: member.key, name: member.name, address: member.address } } });
  const running = studio.start();
  const primary = studio.connect(await running.ready());
  const initial = (await primary("GET", "kuvo/setup")).json;
  await until(() => leases.leaseFor(initial.setup), "The main computer did not claim its relay lease.");
  const headers = { "x-kuvo-from": "mac" };
  const route = `kuvo/computers/${member.key}/unlink`;
  const operation = Buffer.alloc(16, 67).toString("base64url");
  const link = () => readJSON(path.join(studio.home, "run", "link.json"));
  let restore;
  if (process.platform === "win32") {
    restore = await holdWindowsFile(t, path.join(studio.home, "machines.json"), path.join(studio.home, "run", "address-lock-ready"), studio.env);
  } else {
    const mode = fs.statSync(studio.home).mode & 0o777;
    fs.chmodSync(studio.home, mode & ~0o200);
    restore = () => fs.chmodSync(studio.home, mode);
  }
  try {
    const blocked = await primary("POST", route, { operation }, headers);
    assert.equal(blocked.status, 503, blocked.text);
    assert.equal(blocked.json.operation, operation);
    assert.equal(typeof blocked.json.proof.s, "string");
    assert.deepEqual(readJSON(path.join(studio.home, "machines.json")), addresses);
  } finally {
    await restore();
  }
  const saved = link().shared.membershipAndAccess;
  assert.ok(saved.value.left.includes(member.key));
  assert.equal(link().pendingMachineCleanup[member.key], "lab");
  await running.stop();
  const restarted = studio.connect(await studio.start().ready());
  const replay = await restarted("POST", route, { operation }, headers);
  assert.equal(replay.status, 200, replay.text);
  assert.deepEqual(link().shared.membershipAndAccess, saved);
  assert.equal(link().pendingMachineCleanup, undefined);
  assert.deepEqual(readJSON(path.join(studio.home, "machines.json")), [addresses[1]]);
});

test("SSH Add suggests configured addresses and refuses input that cannot name a computer", {
  timeout: 15000,
}, async t => {
  const { main, ask, account, fake, headers, page, releaseMarker } = await addBench(t);
  const config = path.join(account, ".ssh", "config");
  const included = path.join(account, ".ssh", "conf.d");
  write(config, [
    "# my machines", "Host studio mini", "  HostName 10.0.0.5", "host=gpu # comments",
    "Host *.internal !bastion web-?", "Include conf.d/*.conf", "Include ~/elsewhere",
    `Include "${path.join(account, "absolute")}"`, "Host studio", "Host bad:port",
  ].join("\n"));
  write(path.join(included, "b.conf"), "Host late\n");
  write(path.join(included, "a.conf"), "Host early\nInclude conf.d/a.conf\n");
  write(path.join(included, "skipped.txt"), "Host never\n");
  write(path.join(account, "elsewhere"), 'Host "quoted"\n');
  write(path.join(account, "absolute"), "Host last\n");
  const saved = path.join(main.home, "machines.json");
  write(saved, JSON.stringify([{ destination: "Studio", otherAddresses: ["late"] }]));
  assert.deepEqual(await page(), { can: true, hosts: ["mini", "gpu", "early", "quoted", "last"], tries: [] });
  fs.renameSync(releaseMarker, releaseMarker + ".test");
  assert.deepEqual(await page(), {
    can: false, hosts: [], tries: [],
    why: "Kuvo Code on Studio has no files of its own to give another computer yet. Update Kuvo Code here, then try again.",
  });
  fs.renameSync(releaseMarker + ".test", releaseMarker);
  fs.unlinkSync(config);
  assert.deepEqual((await page()).hosts, []);

  const syntax = "Give a host name, or user@host. For a port or an IPv6 address, add a Host for the machine to ~/.ssh/config and give its name.";
  for (const [destination, message] of [
    ...["-oProxyCommand=sh", "host:2222", "ssh://host/path", "::1", "two words", "a\nb", "me@you@host", "@host", "me@", "$(reboot)", "a;b", "a'b"].map(address => [address, syntax]),
    ["", "Give a host name, or user@host."],
    [12, "Give a host name, or user@host."],
    ["This-Mac.localhost", "That’s this computer."],
    ["a".repeat(400), "That's too long for a host's name."],
  ]) {
    const refusal = await ask("POST", "kuvo/computers/add", { destination }, headers);
    assert.equal(refusal.status, 400, refusal.text);
    assert.equal(refusal.json.message, message);
  }
  assert.equal(fs.existsSync(path.join(fake, "log")), false);
});

test("SSH Add preserves an unreadable machine list and recognizes a missing list with saved links", {
  timeout: 15000,
}, async t => {
  const { main, ask, fake, headers, page } = await addBench(t);
  assert.deepEqual(await page(), { can: true, hosts: [], tries: [] });
  const list = path.join(main.home, "machines.json");
  const links = path.join(main.home, "phone-link.json");
  const saved = JSON.stringify({ machines: { lab: { name: "Lab" } } });
  write(links, saved);
  const why = "Studio’s list of machines can’t be read right now.";
  for (const contents of [null, "{ invalid JSON", '[{"identity":"machine"}]']) {
    if (contents !== null) write(list, contents);
    assert.deepEqual(await page(), { can: false, why, hosts: [], tries: [] });
    const refused = await ask("POST", "kuvo/computers/add", { destination: "lab" }, headers);
    assert.equal(refused.status, 503, refused.text);
    assert.equal(refused.json.message, why);
    assert.equal(fs.existsSync(list) ? fs.readFileSync(list, "utf8") : null, contents);
    assert.equal(fs.readFileSync(links, "utf8"), saved);
  }
  assert.equal(fs.existsSync(path.join(fake, "log")), false);
});

test("SSH Add leaves an older account reservation in place", {
  skip: process.platform === "win32" && "The older reservation is a Unix symlink.",
  timeout: 20000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const destination = "old-reservation";
  const marker = path.join(remote, ".kuvo-code-adding");
  const previous = "0123456789abcdef".repeat(3);
  fs.symlinkSync(previous, marker);
  write(path.join(main.home, "ssh", "known_hosts"), `${destination} ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination }, headers);
  assert.equal(started.status, 202, started.text);
  const failed = await until(async () => {
    const attempt = (await page()).tries.find(attempt => attempt.id === started.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "SSH Add did not report the older reservation.");
  assert.equal(failed.failure.message, "An older version of Kuvo Code left an unfinished change on old-reservation. Restart old-reservation to end that change, then sign in to the same OS account and run rm -f ~/.kuvo-code-adding before trying again.");
  assert.equal(fs.readlinkSync(marker), previous);
  assert.equal(fs.existsSync(path.join(remote, ".kuvo-code")), false);
});

test("SSH Add waits for an active account writer and leaves its reservation alone", {
  skip: process.platform === "win32", timeout: 35000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const destination = "busy-account";
  const marker = path.join(remote, ".kuvo-code-adding");
  const token = `guarded-${"51".repeat(24)}`;
  fs.symlinkSync(token, marker);
  const lock = `${marker}.lock`;
  write(lock, "", { mode: 0o600 });
  const entered = path.join(remote, "writer-entered");
  const release = path.join(remote, "release-writer");
  const child = launch("/bin/sh", ["-c", `
    (
      case "$(uname -s)" in
        Darwin) /usr/bin/lockf -t 0 9 ;;
        *) flock -n 9 ;;
      esac || exit 1
      : >"$2"
      while [ ! -f "$3" ]; do sleep 0.1; done
    ) 9<>"$1"
  `, "kuvo-test-writer", lock, entered, release], { PATH: process.env.PATH }, remote);
  t.after(async () => {
    write(release, "");
    await child.stop();
  });
  await until(() => fs.existsSync(entered), child.log);
  write(path.join(main.home, "ssh", "known_hosts"), `${destination} ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination }, headers);
  assert.equal(started.status, 202, started.text);
  const failed = await until(async () => {
    const attempt = (await page()).tries.find(attempt => attempt.id === started.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "SSH Add did not report the account writer.");
  assert.equal(failed.failure.message, "Another Kuvo Code change is in progress on busy-account. Try again once it finishes.");
  assert.equal(fs.readlinkSync(marker), token);
  assert.equal(fs.existsSync(path.join(remote, ".kuvo-code")), false);
});

test("SSH Add recovery can only replace the reservation shown when asked", {
  skip: process.platform === "win32", timeout: 35000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const destination = "interrupted-account";
  const marker = path.join(remote, ".kuvo-code-adding");
  const previous = `guarded-${"53".repeat(24)}`;
  const next = `guarded-${"71".repeat(24)}`;
  fs.symlinkSync(previous, marker);
  write(path.join(main.home, "ssh", "known_hosts"), `${destination} ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination }, headers);
  assert.equal(started.status, 202, started.text);
  const id = started.json.try.id;
  const readTry = async () => (await page()).tries.find(attempt => attempt.id === id);
  const waiting = await until(async () => {
    const attempt = await readTry();
    if (attempt?.state === "failed") throw new Error(attempt.failure.message);
    return attempt?.state === "asking" && attempt;
  }, "SSH Add did not offer recovery.");
  assert.equal(waiting.question.id, "recoverAccount");
  assert.deepEqual(waiting.question.answers.map(answer => answer.id), ["cancel", "recover"]);
  assert.equal(fs.readlinkSync(marker), previous);
  const answer = input => ask("POST", `kuvo/computers/add/${id}/answer`, input, headers);
  assert.equal((await answer({ answer: "recover", at: waiting.question.at + 1 })).status, 409);
  const replacement = `${marker}.replacement`;
  fs.symlinkSync(next, replacement);
  fs.renameSync(replacement, marker);
  assert.equal((await answer({ answer: "recover", at: waiting.question.at })).status, 200);
  const failed = await until(async () => {
    const attempt = await readTry();
    return attempt?.state === "failed" && attempt;
  }, "SSH Add did not refuse the replaced reservation.");
  assert.equal(failed.failure.message, "Another Kuvo Code change is in progress on interrupted-account. Try again once it finishes.");
  assert.equal(fs.readlinkSync(marker), next);
  assert.equal(fs.existsSync(path.join(remote, ".kuvo-code")), false);
});

test("SSH Add reports that it cannot prepare an invalid account lock", {
  skip: process.platform === "win32", timeout: 30000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const destination = "invalid-account-lock";
  const marker = path.join(remote, ".kuvo-code-adding");
  const sentinel = path.join(remote, "fixture-file");
  write(sentinel, "do not change this file");
  fs.symlinkSync(sentinel, `${marker}.lock`);
  write(path.join(main.home, "ssh", "known_hosts"), `${destination} ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination }, headers);
  assert.equal(started.status, 202, started.text);
  const failed = await until(async () => {
    const attempt = (await page()).tries.find(attempt => attempt.id === started.json.try.id);
    return attempt?.state === "failed" && attempt;
  }, "SSH Add did not report the failed account reservation.");
  assert.equal(failed.failure.message, "Kuvo Code couldn’t prepare the OS account on invalid-account-lock. Check that you can write to your home folder there, then try again.");
  assert.equal(fs.readlinkSync(`${marker}.lock`), sentinel);
  assert.equal(fs.readFileSync(sentinel, "utf8"), "do not change this file");
  assert.equal(fs.existsSync(marker), false);
  assert.equal(fs.existsSync(path.join(remote, ".kuvo-code")), false);
});

test("SSH Add keeps older Mac sessions in place and finishes enrollment", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 45000,
}, async t => {
  const { main, ask, remote, headers, page } = await addBench(t);
  const old = path.join(remote, "Library", "Application Support", "run.kuvo.code");
  const database = path.join(old, "opencode", "opencode.db");
  const keeper = path.join(old, "box", "run", "keeper.json");
  write(database, "old sessions");
  write(keeper, "{}");
  const before = fs.readdirSync(old, { recursive: true }).sort();
  write(path.join(main.home, "ssh", "known_hosts"), `lab ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination: "lab" }, headers);
  assert.equal(started.status, 202, started.text);
  const done = await until(async () => {
    const attempt = (await page()).tries.find(attempt => attempt.id === started.json.try.id);
    return ["done", "failed"].includes(attempt?.state) && attempt;
  }, "SSH Add did not finish.", 35000);
  assert.equal(done.state, "done");
  const info = readJSON(path.join(remote, ".kuvo-code", "run", "serve.json"));
  t.after(() => { try { process.kill(info.pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; } });
  assert.ok(done.computer.key);
  assert.ok(done.steps.find(step => step.id === "files").detail);
  assert.deepEqual(fs.readdirSync(old, { recursive: true }).sort(), before);
  assert.equal(fs.readFileSync(database, "utf8"), "old sessions");
  assert.equal(fs.readFileSync(keeper, "utf8"), "{}");
});

test("SSH Add preserves an independent installation that appeared after the probe", {
  skip: process.platform === "win32" || looseOnLinux, timeout: 45000,
}, async t => {
  const fixture = await addBench(t, { openCode: true });
  const { computer, main, ask, remote, fake, headers, page, openCode } = fixture;
  const independent = await computer("Independent");
  const existing = independent.connect(await independent.start().ready());
  const setup = (await existing("GET", "kuvo/setup")).json.setup;
  assert.notEqual(setup, (await ask("GET", "kuvo/setup")).json.setup);
  const destination = "enrolled-during-add";
  const installed = path.join(remote, ".kuvo-code");
  const { selectedKey } = await selectedSshCredentials(fixture);
  write(path.join(main.home, "box/kuvo-settings-v1.json"), JSON.stringify({
    model: "fixture/model", headers: { Authorization: "an inline token" }, mcp: {
      local: { type: "local", command: ["fixture"], environment: { TOKEN: `{file:/source/home/keys/${selectedKey}}` } },
      remote: { type: "remote", url: "https://fixture.invalid", headers: { Authorization: "an inline MCP token" } },
    },
  }));
  const hold = path.join(fake, `hold-${destination}`);
  write(hold, "ssh-enroll");
  t.after(() => fs.rmSync(hold, { force: true }));
  write(path.join(main.home, "ssh", "known_hosts"), `${destination} ssh-ed25519 ${key(8)}\n`);
  const started = await ask("POST", "kuvo/computers/add", { destination, credentials: [] }, headers);
  assert.equal(started.status, 202, started.text);
  const readTry = async () => (await page()).tries.find(attempt => attempt.id === started.json.try.id);
  await until(async () => {
    const attempt = await readTry();
    if (attempt?.state === "failed") throw new Error(attempt.failure.message);
    return attempt?.steps.some(step => step.id === "joining" && step.state === "now");
  }, "SSH Add did not reach enrollment.", 30000);
  assert.deepEqual(readJSON(path.join(installed, "box/kuvo-settings-v1.json")), { model: "fixture/model" });
  assert.deepEqual(openCode.signIns(), []);
  assert.equal(openCode.pids().length, 0, "no sign-ins chosen, no OpenCode started");
  assert.equal(fs.existsSync(path.join(installed, "box", "keys", selectedKey)), false);
  const state = readJSON(path.join(independent.home, "run", "link.json"));
  assert.equal(state.setup.id, setup);
  const link = path.join(installed, "run", "link.json");
  const kept = path.join(installed, "box", "keys", "KUVO_KEY_EXISTING");
  write(link, JSON.stringify(state));
  write(kept, "existing key");
  fs.unlinkSync(hold);
  const refused = await until(async () => {
    const attempt = await readTry();
    return attempt?.state === "failed" && attempt;
  }, "The second installation was not refused.");
  assert.match(refused.failure.message, /connect over SSH to your own OS account/);
  assert.equal(refused.failure.again, false);
  assert.deepEqual(readJSON(link), state);
  assert.equal(fs.readFileSync(kept, "utf8"), "existing key");
  assert.equal((await existing("GET", "kuvo/setup")).json.setup, setup);
});

// A Linux computer added over SSH is installed the way every Linux computer is: from the running
// signed release, by its own installer, with its keeper and its start after a restart (in WSL 2
// the Windows sign-in task, elsewhere the crontab line). Then a restart brings it back.
test("SSH Add installs a Linux computer from the signed release, with the keeper that brings it back after a restart", {
  skip: process.platform !== "linux", timeout: 240_000,
}, async t => {
  const implementation = boxBinary();
  const { computer, relay } = await bench(t);
  const pin = readJSON(new URL("../../box/resources/shared/engine-pin.json", import.meta.url)).version;
  const { selected, version, feed, install } = await signedLinuxRelease(t, implementation, relay);
  let remote, fake, tools;
  const main = await computer("Studio", implementation, folder => {
    fake = path.join(folder, "ssh");
    remote = path.join(folder, "remote");
    tools = path.join(remote, "tools");
    write(path.join(fake, "ssh"), addSshStandIn, { mode: 0o700 });
    write(path.join(fake, "hostkey"), "ssh-ed25519 " + key(8));
    return {
      KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SSH: path.join(fake, "ssh"), FAKE_SSH: fake, FAKE_SSH_HOME: remote,
      ...install(folder),
    };
  });
  const home = path.join(remote, ".kuvo-code");
  const starter = path.join(home, "bin", "kuvo-start");
  const side = onWsl ? windowsSide(process.env.WSL_DISTRO_NAME, home) : undefined;
  // Its keeper's own stop, then (in WSL) its disposable sign-in task, before the bench's folders go.
  const cleanUp = () => {
    try {
        if (fs.existsSync(starter)) spawnSync("/bin/sh", [starter, "off"], { cwd: home, env: { ...process.env, HOME: remote }, timeout: 20000 });
      } finally { side?.remove(); }
    };
    try {
    const ask = main.connect(await main.start().ready());
    const headers = { "x-kuvo-from": "mac" };
    const page = () => ask("GET", "kuvo/computers/add");
    // One selected key goes with it, copied into the installed computer before it joins.
    write(path.join(main.home, "box", "keys", "KUVO_KEY_SSH_SAMPLE"), "selected fixture key", { mode: 0o600 });
    const checklist = await ask("GET", "kuvo/computers/add/credentials", undefined, headers);
    assert.equal(checklist.status, 200, checklist.text);
    const credentials = checklist.json.items.filter(item => item.label === "KUVO_KEY_SSH_SAMPLE").map(item => item.id);
    assert.equal(credentials.length, 1, checklist.text);
    const begun = await ask("POST", "kuvo/computers/add", { destination: "lab", credentials }, headers);
    assert.equal(begun.status, 202, begun.text);
    const id = begun.json.try.id;
    const attempt = async () => (await page()).json.tries.find(each => each.id === id);
    const question = await until(async () => {
      const now = await attempt();
      if (now?.state === "failed") throw new Error(now.failure.message);
      return now?.state === "asking" && now.question;
    }, "The host key was never shown.");
    const trusted = await ask("POST", `kuvo/computers/add/${id}/answer`, { answer: "trust", at: question.at }, headers);
    assert.equal(trusted.status, 200, trusted.text);
    const done = await until(async () => {
      const now = await attempt();
      if (now?.state === "failed") throw new Error(now.failure.message);
      return now?.state === "done" && now;
    }, "SSH Add did not complete.", 180_000);

    // Installed as a Linux computer is: its release selected, its keeper's start after a restart.
    assert.equal(fs.readlinkSync(path.join(home, "bin")), `${selected}/bin`);
    assert.equal(readJSON(path.join(home, selected, "box.json")).version, version);
    assert.equal(fs.existsSync(path.join(home, "updates", "install")), false, "the installer's staging and media are cleared");
    assert.equal(fs.readFileSync(path.join(home, "box", "keys", "KUVO_KEY_SSH_SAMPLE"), "utf8"), "selected fixture key");
    assert.equal(fs.existsSync(feed.calls), false, "a Kuvo install does not fetch compatibility engine bytes");
    assert.equal(fs.existsSync(path.join(home, "engine", pin, "opencode")), false, "copying an integration key doesn't install OpenCode");
    assert.equal(fs.existsSync(path.join(home, "run", ".ssh-fresh-add")), false);
    if (side) {
      assert.equal(fs.readFileSync(path.join(home, "run", "wsl-task"), "utf8"), side.task + "\n");
      assert.equal(side.details().action, side.action("kuvo-start"));
    } else {
      assert.equal(fs.readFileSync(path.join(tools, "table"), "utf8"), "30 7 * * * /bin/true\n" +
        '@reboot sh "$HOME/.kuvo-code/bin/kuvo-start" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n');
    }
    const member = async previous => until(async () => {
      const file = path.join(home, "run", "serve.json");
      if (!fs.existsSync(file)) return;
      const record = readJSON(file);
      if (record.pid === previous) return;
      const reply = await request(record, "GET", "kuvo/setup").catch(() => null);
      return reply?.status === 200 && reply.json.you.key === done.computer.key && reply.json.you.role === "member" && record;
    }, () => `The computer did not answer as a member.\n${["serve.log", "engine.log"].map(name => {
      const log = path.join(home, "run", name);
      return fs.existsSync(log) ? fs.readFileSync(log, "utf8").slice(-2000) : "";
    }).join("\n")}`, 60_000);
    const before = await member();

    // A restart: the keeper and its resident go at once, then the computer's start brings them back.
    // (Gone, or a zombie no init has reaped yet.)
    const alive = pid => {
      try { process.kill(pid, 0); } catch { return false; }
      try { return !/^\d+ \(.*\) Z/.test(fs.readFileSync(`/proc/${pid}/stat`, "utf8")); } catch { return false; }
    };
    const keeper = Number(fs.readFileSync(path.join(home, "run", "box.pid"), "utf8"));
    for (const pid of [keeper, before.pid]) if (Number.isSafeInteger(pid) && pid > 1) process.kill(pid, "SIGKILL");
    await until(() => !alive(keeper) && !alive(before.pid), "The keeper and its resident did not stop.");
    if (side) {
      // (A run still under way ignores another start.)
      await until(() => side.windows(`(Get-ScheduledTask -TaskName ${side.name}).State`) !== "Running",
        "The sign-in task's run did not end with its keeper.", 30_000);
      side.windows(`Start-ScheduledTask -TaskName ${side.name}`);
    } else {
      // As cron runs it after a reboot: the account's own HOME and PATH, nothing else.
      const booted = spawnSync("/bin/sh", ["-c", fs.readFileSync(path.join(tools, "table"), "utf8").split("\n")
        .find(line => line.startsWith("@reboot")).replace(/^@reboot /, "")], {
        env: { HOME: remote, PATH: "/usr/bin:/bin" }, timeout: 30000,
      });
      assert.equal(booted.status, 0, String(booted.stderr));
    }
    const after = await member(before.pid);
    assert.notEqual(after.pid, before.pid);
  } finally {
    cleanUp();
  }
});
