// Real Rust boxes in temporary homes with disposable vault key stores.
// Exercises single-file encrypted Vault backup on Box A and restore on fresh Box B:
// all item kinds, values, Only on This Computer, permissions (kept vs dropped to nobody),
// zero plaintext in the backup file / answers / logs, wrong-password code, and relay refusal.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, relayAddress, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const VAULT = "kuvo/vault";
const BACKUP = `${VAULT}/backup`;
const app = { "x-kuvo-from": "app" };

const BACKUP_PASSWORD_NFC = "  caf\u00E9-backup-pass-99  ";
const BACKUP_PASSWORD_NFD = "  cafe\u0301-backup-pass-99  ";

const SECRETS = [
  "fixture-backup-login-pw-01!",
  "fixture-backup-api-key-02",
  "fixture-backup-file-cert-body-03",
  "fixture-backup-note-recovery-04",
  "fixture-backup-local-router-05",
  "fixture-backup-integration-token-06",
  "fixture-backup-bank-onlya-07",
  BACKUP_PASSWORD_NFC,
  BACKUP_PASSWORD_NFD,
];

function assertNoSecrets(text, where) {
  for (const secret of SECRETS) {
    assert.ok(!text.includes(secret), `secret leaked in ${where}`);
    assert.ok(!text.includes(secret.trim()), `trimmed secret leaked in ${where}`);
  }
}

function createBot(home, id, name) {
  const dir = path.join(home, "bots", id);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "bot.json"), JSON.stringify({ kuvo: 1, id, name }));
  fs.writeFileSync(path.join(dir, "session"), `ses_${id}\n`);
}

function createProjects(home, directories) {
  const boxDir = path.join(home, "box");
  fs.mkdirSync(boxDir, { recursive: true });
  fs.writeFileSync(
    path.join(boxDir, "projects.json"),
    JSON.stringify({ version: 1, projects: directories.map(directory => ({ directory })) }),
  );
}

test("vault backup seals all item kinds into one encrypted file, restores onto a fresh box with exact values and permissions, leaks nothing, and refuses relay callers", {
  timeout: 90000,
}, async t => {
  const fixture = await bench(t);
  const boxA = await fixture.computer("Backup Source Mac");
  const boxB = await fixture.computer("Fresh Restore Mac");

  // Set up bots and projects before starting: bot_shared and keptProject exist on both;
  // bot_onlya and goneProject exist only on Box A.
  const keptProject = path.join(boxB.home, "proj-kept");
  const goneProject = path.join(boxA.home, "proj-gone");
  fs.mkdirSync(keptProject, { recursive: true });
  fs.mkdirSync(goneProject, { recursive: true });

  createBot(boxA.home, "bot_shared", "Shared Bot");
  createBot(boxA.home, "bot_onlya", "Old Bot");
  createProjects(boxA.home, [keptProject, goneProject]);

  createBot(boxB.home, "bot_shared", "Shared Bot");
  createProjects(boxB.home, [keptProject]);

  const procA = boxA.start();
  const procB = boxB.start();
  const askA = boxA.connect(await procA.ready());
  const askB = boxB.connect(await procB.ready());

  // 1. Both boxes advertise vault.backup.
  const infoA = await askA("GET", "kuvo/info");
  assert.equal(infoA.status, 200, infoA.text);
  assert.ok(infoA.json.features.includes("vault.backup"), "kuvo/info missing vault.backup");

  // 2. Last backup is initially null.
  const lastBefore = await askA("GET", `${BACKUP}/last`, undefined, app);
  assert.equal(lastBefore.status, 200, lastBefore.text);
  assert.equal(lastBefore.json.last, null);

  // 3. Populate Box A with all item kinds + permissions + Only on This Computer.
  // Sign-in: My Bots + Asks First
  const rLogin = await askA("POST", `${VAULT}/items`, {
    kind: "login",
    name: "GitHub",
    sites: ["https://github.com"],
    username: "octo@acme.test",
    values: { password: SECRETS[0] },
  }, app);
  assert.equal(rLogin.status, 200, rLogin.text);
  const gLogin = await askA("POST", `${VAULT}/grants`, {
    item: rLogin.json.item.id,
    who: { bots: true },
    how: "ask",
  }, app);
  assert.equal(gLogin.status, 200, gLogin.text);

  // API key: bot_shared (Own) + bot_onlya (Ask)
  const rApi = await askA("POST", `${VAULT}/items`, {
    kind: "key",
    name: "Stripe",
    values: { key: SECRETS[1] },
  }, app);
  assert.equal(rApi.status, 200, rApi.text);
  // (An API key or a file is My Bots' when added, #5655: its first named grant replaces that.)
  const gApi1 = await askA("POST", `${VAULT}/grants`, { item: rApi.json.item.id, who: { bot: "bot_shared" }, how: "own", replaceScope: true }, app);
  assert.equal(gApi1.status, 200, gApi1.text);
  const gApi2 = await askA("POST", `${VAULT}/grants`, { item: rApi.json.item.id, who: { bot: "bot_onlya" }, how: "ask" }, app);
  assert.equal(gApi2.status, 200, gApi2.text);

  // SSH key (generated Ed25519): ONLY bot_onlya -> must become nobody on Box B!
  const rSsh = await askA("POST", `${VAULT}/items`, {
    kind: "key",
    name: "Deploy SSH",
    generate: "ed25519",
  }, app);
  assert.equal(rSsh.status, 200, rSsh.text);
  const sshPubKey = rSsh.json.item.sshPublicKey;
  assert.ok(sshPubKey && sshPubKey.startsWith("ssh-ed25519 "), "generated SSH public key");
  const gSsh = await askA("POST", `${VAULT}/grants`, {
    item: rSsh.json.item.id,
    who: { bot: "bot_onlya" },
    how: "own",
    replaceScope: true,
  }, app);
  assert.equal(gSsh.status, 200, gSsh.text);

  // Sign-in restricted ONLY to bot_onlya -> must also become nobody on Box B (never default My Bots)!
  const rBank = await askA("POST", `${VAULT}/items`, {
    kind: "login",
    name: "Bank Login",
    sites: ["https://bank.acme.test"],
    username: "treasury@acme.test",
    values: { password: SECRETS[6] },
  }, app);
  assert.equal(rBank.status, 200, rBank.text);
  const gBank = await askA("POST", `${VAULT}/grants`, {
    item: rBank.json.item.id,
    who: { bot: "bot_onlya" },
    how: "ask",
    replaceScope: true,
  }, app);
  assert.equal(gBank.status, 200, gBank.text);

  // File item: keptProject (Ask) + goneProject (Own)
  const rFile = await askA("POST", `${VAULT}/items`, {
    kind: "file",
    name: "TLS Cert",
    fileName: "server.pem",
    values: { file: SECRETS[2] },
  }, app);
  assert.equal(rFile.status, 200, rFile.text);
  const gFile1 = await askA("POST", `${VAULT}/grants`, { item: rFile.json.item.id, who: { project: keptProject }, how: "ask", replaceScope: true }, app);
  assert.equal(gFile1.status, 200, gFile1.text);
  const gFile2 = await askA("POST", `${VAULT}/grants`, { item: rFile.json.item.id, who: { project: goneProject }, how: "own" }, app);
  assert.equal(gFile2.status, 200, gFile2.text);

  // Note item: readable = true, My Bots Own
  const rNote = await askA("POST", `${VAULT}/items`, {
    kind: "note",
    name: "Recovery Codes",
    readable: true,
    values: { note: SECRETS[3] },
  }, app);
  assert.equal(rNote.status, 200, rNote.text);
  const gNote = await askA("POST", `${VAULT}/grants`, { item: rNote.json.item.id, who: { bots: true }, how: "own" }, app);
  assert.equal(gNote.status, 200, gNote.text);

  // Only on This Computer login
  const rLocal = await askA("POST", `${VAULT}/items`, {
    kind: "login",
    name: "Local Router",
    sites: ["router.local"],
    username: "admin",
    onlyHere: true,
    values: { password: SECRETS[4] },
  }, app);
  assert.equal(rLocal.status, 200, rLocal.text);

  // Integration token credential (must be excluded from backup!)
  const rIntegration = await askA("POST", `${VAULT}/items`, {
    kind: "key",
    name: "Marketplace · github · 0123456789abcdef",
    values: { oauth: SECRETS[5] },
  }, app);
  assert.equal(rIntegration.status, 200, rIntegration.text);

  // Sanity-check Box A grants before backing up.
  const vaultABefore = await askA("GET", VAULT, undefined, app);
  assert.equal(vaultABefore.status, 200, vaultABefore.text);
  assert.deepEqual(
    vaultABefore.json.grants.filter(g => g.item === rSsh.json.item.id).map(g => g.who),
    [{ bot: "bot_onlya" }],
    "Box A Deploy SSH must be restricted to bot_onlya before backup",
  );
  assert.deepEqual(
    vaultABefore.json.grants.filter(g => g.item === rBank.json.item.id).map(g => g.who),
    [{ bot: "bot_onlya" }],
    "Box A Bank Login must be restricted to bot_onlya before backup",
  );

  // 4. Back up Box A to one encrypted `.kuvobackup` file.
  const backupDir = path.join(boxA.home, "scratch-backups");
  fs.mkdirSync(backupDir, { recursive: true });
  const backupFile = path.join(backupDir, "kuvo-vault-fixture.kuvobackup");

  const backed = await askA("POST", BACKUP, {
    path: backupFile,
    password: BACKUP_PASSWORD_NFC,
  }, app);
  assert.equal(backed.status, 200, backed.text);
  assertNoSecrets(backed.text, "POST kuvo/vault/backup response");
  assert.equal(backed.json.items, 7);
  assert.deepEqual(backed.json.excluded, []);
  assert.ok(backed.json.size > 0);
  assert.ok(fs.existsSync(backupFile), "backup file exists");
  assert.equal(fs.readdirSync(backupDir).length, 1, "no leftover temp files");

  // File has private permissions and holds zero plaintext secrets or item names.
  if (process.platform !== "win32") {
    const mode = fs.statSync(backupFile).mode & 0o777;
    assert.equal(mode, 0o600, `expected 0600 permissions, got ${mode.toString(8)}`);
  }
  const rawBackup = fs.readFileSync(backupFile);
  for (const plain of [...SECRETS, "GitHub", "Stripe", "Deploy SSH", "Bank Login", "TLS Cert", "Recovery Codes", "Local Router", sshPubKey]) {
    assert.ok(!rawBackup.includes(Buffer.from(plain)), `plaintext "${plain.slice(0, 20)}" leaked in .kuvobackup file`);
  }

  // Last backup row is saved without the password.
  const lastAfter = await askA("GET", `${BACKUP}/last`, undefined, app);
  assert.equal(lastAfter.status, 200, lastAfter.text);
  assertNoSecrets(lastAfter.text, "GET kuvo/vault/backup/last");
  assert.equal(lastAfter.json.last.path, backupFile);
  assert.equal(lastAfter.json.last.items, 7);
  assert.equal(lastAfter.json.last.size, backed.json.size);
  const lastOnDisk = fs.readFileSync(path.join(boxA.home, "box", "vault", "backup-last.json"), "utf8");
  assertNoSecrets(lastOnDisk, "backup-last.json");

  // 5. On fresh Box B (no Vault made yet): wrong password is refused cleanly.
  const vaultBBefore = await askB("GET", VAULT, undefined, app);
  assert.equal(vaultBBefore.status, 200, vaultBBefore.text);
  assert.equal(vaultBBefore.json.state.made, false);

  const wrongPw = await askB("POST", `${BACKUP}/open`, {
    path: backupFile,
    password: "not-the-right-password",
  }, app);
  assert.equal(wrongPw.status, 400, wrongPw.text);
  assert.equal(wrongPw.json.code, "wrong_password");
  assert.equal(wrongPw.json.message, "That password didn't open this backup.");

  // 6. Open backup on Box B with NFD Unicode equivalent of the password.
  const opened = await askB("POST", `${BACKUP}/open`, {
    path: backupFile,
    password: BACKUP_PASSWORD_NFD,
  }, app);
  assert.equal(opened.status, 200, opened.text);
  assertNoSecrets(opened.text, "POST kuvo/vault/backup/open response");
  assert.equal(opened.json.computer, "Backup Source Mac");
  assert.equal(opened.json.total, 7);
  assert.equal(opened.json.toAdd, 7);
  assert.equal(opened.json.alreadyInVault, 0);
  assert.equal(opened.json.onlyHereCount, 1);
  assert.deepEqual(opened.json.byKind, {
    signIns: 3,
    apiKeys: 1,
    sshKeys: 1,
    files: 1,
    notes: 1,
  });

  // 7. Restore onto fresh Box B!
  const restored = await askB("POST", `${BACKUP}/restore`, {
    token: opened.json.token,
  }, app);
  assert.equal(restored.status, 200, restored.text);
  assertNoSecrets(restored.text, "POST kuvo/vault/backup/restore response");
  assert.equal(restored.json.added.length, 7);
  assert.equal(restored.json.alreadyInVault.length, 0);
  assert.equal(restored.json.failed.length, 0);

  // Replay of consumed token returns 410 token_expired.
  const replay = await askB("POST", `${BACKUP}/restore`, { token: opened.json.token }, app);
  assert.equal(replay.status, 410, replay.text);
  assert.equal(replay.json.code, "token_expired");

  // 8. Verify Box B has a freshly made Vault with all 7 items, exact values, and exact permissions.
  const vaultBAfter = await askB("GET", VAULT, undefined, app);
  assert.equal(vaultBAfter.status, 200, vaultBAfter.text);
  assertNoSecrets(vaultBAfter.text, "GET kuvo/vault on Box B");
  assert.equal(vaultBAfter.json.state.made, true);
  assert.equal(vaultBAfter.json.items.length, 7);

  const byName = name => vaultBAfter.json.items.find(i => i.name === name);
  const grantsOf = id => vaultBAfter.json.grants.filter(g => g.item === id);

  // Verify exact values for each non-SSH item and exact SSH public key for the SSH item.
  const checks = [
    ["GitHub", { password: SECRETS[0] }],
    ["Stripe", { key: SECRETS[1] }],
    ["TLS Cert", { file: SECRETS[2] }],
    ["Recovery Codes", { note: SECRETS[3] }],
    ["Local Router", { password: SECRETS[4] }],
    ["Bank Login", { password: SECRETS[6] }],
  ];
  for (const [name, values] of checks) {
    const item = byName(name);
    assert.ok(item, `missing restored item ${name}`);
    const same = await askB("POST", `${VAULT}/items/${item.id}/same`, { values }, app);
    assert.equal(same.status, 200, same.text);
    assert.equal(same.json.same, true, `value mismatch for ${name}`);
  }

  const ghB = byName("GitHub");
  assert.deepEqual(grantsOf(ghB.id).map(g => ({ who: g.who, how: g.how })), [{ who: { bots: true }, how: "ask" }]);

  const stripeB = byName("Stripe");
  assert.deepEqual(grantsOf(stripeB.id).map(g => ({ who: g.who, how: g.how })), [{ who: { bot: "bot_shared" }, how: "own" }]);

  const sshB = byName("Deploy SSH");
  assert.equal(sshB.sshPublicKey, sshPubKey, "restored SSH key matches original public key");
  assert.equal(grantsOf(sshB.id).length, 0, "missing-bot SSH key must default to nobody");

  const bankB = byName("Bank Login");
  assert.equal(grantsOf(bankB.id).length, 0, "missing-bot Website Sign-in must default to nobody");

  const certB = byName("TLS Cert");
  assert.equal(certB.fileName, "server.pem");
  const certGrants = grantsOf(certB.id);
  assert.equal(certGrants.length, 1);
  assert.equal(certGrants[0].how, "ask");
  assert.equal(fs.realpathSync(certGrants[0].who.project), fs.realpathSync(keptProject));

  const noteB = byName("Recovery Codes");
  assert.equal(noteB.readable, true);
  assert.deepEqual(grantsOf(noteB.id).map(g => ({ who: g.who, how: g.how })), [{ who: { bots: true }, how: "own" }]);

  const routerB = byName("Local Router");
  assert.ok(routerB.onlyOnComputer, "onlyOnComputer must be set after restore");
  assert.equal(routerB.onlyOnComputerName, "Fresh Restore Mac");
  assert.equal(routerB.onlyOnComputerAway, false);

  // Restoring sets grants atomically on creation — never temporarily granting My Bots and revoking it.
  const actB = await askB("GET", `${VAULT}/activity`, undefined, app);
  assert.equal(actB.status, 200, actB.text);
  const ungranted = (actB.json.entries || []).filter(e => e.what === "ungranted");
  assert.equal(ungranted.length, 0, `expected zero ungranted activity entries, got ${JSON.stringify(ungranted)}`);

  // 9. Second open + restore on Box B adds 0 items and overwrites nothing.
  const openAgain = await askB("POST", `${BACKUP}/open`, {
    path: backupFile,
    password: BACKUP_PASSWORD_NFC,
  }, app);
  assert.equal(openAgain.status, 200, openAgain.text);
  assert.equal(openAgain.json.toAdd, 0);
  assert.equal(openAgain.json.alreadyInVault, 7);
  const forgetRes = await askB("POST", `${BACKUP}/forget`, { token: openAgain.json.token }, app);
  assert.equal(forgetRes.status, 200, forgetRes.text);

  // 10. Relay caller is refused with 403 local_only on all 5 routes.
  if (hasWire()) {
    const link = readJSON(path.join(boxA.home, "run", "link.json"));
    const address = relayAddress(Buffer.from(link.secret, "base64url"));
    await until(() => fixture.relay.has(address), "box A did not connect to fixture relay", 20000);
    const desktop = await relayDesktop(t, fixture.relay, boxA, askA, Buffer.alloc(32, 84), 512, "Backup desktop");
    for (const [method, route, body] of [
      ["POST", BACKUP, { path: backupFile, password: BACKUP_PASSWORD_NFC }],
      ["GET", `${BACKUP}/last`, undefined],
      ["POST", `${BACKUP}/open`, { path: backupFile, password: BACKUP_PASSWORD_NFC }],
      ["POST", `${BACKUP}/restore`, { token: "bkp_relay" }],
      ["POST", `${BACKUP}/forget`, { token: "bkp_relay" }],
    ]) {
      const overRelay = await desktop.ask(method, route, body);
      assert.equal(overRelay.status, 403, `${method} ${route} over relay should be 403`);
      assert.equal(overRelay.json.code, "local_only");
    }
  }

  // 11. Verify no secret or password ever appeared in Vault activity or box logs.
  for (const [label, box, proc, ask] of [
    ["Box A", boxA, procA, askA],
    ["Box B", boxB, procB, askB],
  ]) {
    const activity = await ask("GET", `${VAULT}/activity`, undefined, app);
    assert.equal(activity.status, 200, activity.text);
    assertNoSecrets(activity.text, `${label} kuvo/vault/activity`);
    if (typeof proc.log === "string") {
      assertNoSecrets(proc.log, `${label} process log`);
    }
    const logDir = path.join(box.home, "logs");
    if (fs.existsSync(logDir)) {
      for (const file of fs.readdirSync(logDir)) {
        const full = path.join(logDir, file);
        if (fs.statSync(full).isFile()) {
          assertNoSecrets(fs.readFileSync(full, "utf8"), `${label} log file ${file}`);
        }
      }
    }
  }
});
