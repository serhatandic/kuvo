// Real Rust box in a temporary home with disposable vault key store.
// Exercises password-manager export import: read, add 2 of 5 with chosen grants,
// no password in any answer or log, encrypted export refusal codes, and relay refusal.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, relayAddress, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const VAULT = "kuvo/vault";
const IMPORT = `${VAULT}/import`;
const app = { "x-kuvo-from": "app" };

const SECRETS = [
  "fixture-import-secret-alpha-01!",
  "  fixture-import-secret-beta \"02\"  ",
  "fixture-import-secret-gamma-03",
  "fixture-import-secret-delta-04",
  "fixture-import-secret-epsilon-05",
];

function assertNoSecrets(text, where) {
  for (const secret of SECRETS) {
    assert.ok(!text.includes(secret), `password leaked in ${where}`);
    assert.ok(!text.includes(secret.trim()), `trimmed password leaked in ${where}`);
  }
}

test("vault import reads an export, adds 2 of 5 with chosen permissions, leaks no passwords, and refuses encrypted files and relay callers", {
  timeout: 60000,
}, async t => {
  const fixture = await bench(t);
  const box = await fixture.computer("Import Mac");
  const proc = box.start();
  const ask = box.connect(await proc.ready());

  // Box advertises vault.import in kuvo/info.
  const info = await ask("GET", "kuvo/info");
  assert.equal(info.status, 200, info.text);
  assert.ok(info.json.features.includes("vault.import"), "kuvo/info missing vault.import");

  // Create a synthetic 5-login Bitwarden JSON export (plus 1 card, 1 identity, 1 trashed login).
  const exportDir = path.join(box.home, "scratch-exports");
  fs.mkdirSync(exportDir, { recursive: true });
  const exportFile = path.join(exportDir, "bitwarden-fixture.json");
  fs.writeFileSync(exportFile, JSON.stringify({
    encrypted: false,
    items: [
      {
        id: "1", type: 1, name: "Cloudflare",
        notes: "Fixture note",
        fields: [{ name: "Account", value: "123", type: 0 }],
        login: {
          uris: [{ uri: "https://dash.cloudflare.com/login" }],
          username: "ops@acme.test",
          password: SECRETS[0],
          totp: "otpauth://totp/CF?secret=FAKE",
        },
      },
      {
        id: "2", type: 1, name: "Linear",
        login: {
          uris: [{ uri: "androidapp://com.linear.app" }, { uri: "https://linear.app" }],
          username: "team@acme.test",
          password: SECRETS[1],
        },
      },
      {
        id: "3", type: 1, name: "Stripe",
        login: { uris: [{ uri: "https://dashboard.stripe.com" }], username: "pay@acme.test", password: SECRETS[2] },
      },
      {
        id: "4", type: 1, name: "Figma",
        login: { uris: [{ uri: "https://figma.com" }], username: "design@acme.test", password: SECRETS[3] },
      },
      {
        id: "5", type: 1, name: "PostHog",
        login: { uris: [{ uri: "https://us.posthog.com" }], username: "metrics@acme.test", password: SECRETS[4] },
      },
      {
        id: "6", type: 1, name: "Deleted Old",
        deletedDate: "2026-01-01T00:00:00.000Z",
        login: { uris: [{ uri: "https://old.example.test" }], username: "old", password: "deleted-pw" },
      },
      { id: "7", type: 3, name: "Corporate Card" },
      { id: "8", type: 4, name: "Work Identity" },
    ],
  }));

  // 1. Read the export file: 5 sign-ins returned, no passwords in the answer.
  const read = await ask("POST", `${IMPORT}/read`, { path: exportFile }, app);
  assert.equal(read.status, 200, read.text);
  assertNoSecrets(read.text, "import/read response");
  assert.equal(read.json.source, "bitwarden");
  assert.equal(read.json.format, "json");
  assert.equal(read.json.items.length, 5);
  assert.equal(read.json.skipped.cards, 1);
  assert.equal(read.json.skipped.identities, 1);
  assert.equal(read.json.skipped.archivedOrTrashed, 1);
  assert.equal(read.json.skipped.total, 2);
  assert.equal(read.json.leftOutFields.totp, 1);
  assert.equal(read.json.leftOutFields.notes, 1);
  assert.equal(read.json.leftOutFields.customFields, 1);

  const cloudflare = read.json.items.find(i => i.name === "Cloudflare");
  const linear = read.json.items.find(i => i.name === "Linear");
  assert.equal(cloudflare.site, "dash.cloudflare.com");
  assert.equal(linear.site, "linear.app");
  assert.equal(cloudflare.alreadyInVault, false);

  // 2. Add 2 of the 5 sign-ins with a specific bot grant + askFirst.
  const botId = "bot_importfixture";
  const botDir = path.join(box.home, "bots", botId);
  fs.mkdirSync(botDir, { recursive: true });
  fs.writeFileSync(path.join(botDir, "bot.json"), JSON.stringify({ kuvo: 1, id: botId, name: "Import Bot" }));
  fs.writeFileSync(path.join(botDir, "session"), "ses_importfixture\n");

  const added = await ask("POST", `${IMPORT}/add`, {
    token: read.json.token,
    ids: [cloudflare.id, linear.id],
    who: [{ bot: botId }],
    askFirst: true,
  }, app);
  assert.equal(added.status, 200, added.text);
  assertNoSecrets(added.text, "import/add response");
  assert.equal(added.json.added.length, 2);
  assert.equal(added.json.failed.length, 0);

  // Token is consumed after a successful add.
  const replay = await ask("POST", `${IMPORT}/add`, {
    token: read.json.token,
    ids: [cloudflare.id],
  }, app);
  assert.equal(replay.status, 410, replay.text);
  assert.equal(replay.json.code, "token_expired");

  // 3. Verify only those 2 items exist in the Vault, with exact passwords and permissions.
  const vault = await ask("GET", VAULT, undefined, app);
  assert.equal(vault.status, 200, vault.text);
  assertNoSecrets(vault.text, "GET kuvo/vault");
  assert.equal(vault.json.items.length, 2);
  const savedCf = vault.json.items.find(i => i.name === "Cloudflare");
  const savedLin = vault.json.items.find(i => i.name === "Linear");
  assert.ok(savedCf && savedLin);

  for (const [saved, expectedPassword] of [[savedCf, SECRETS[0]], [savedLin, SECRETS[1]]]) {
    const check = await ask("POST", `${VAULT}/items/${saved.id}/same`, {
      values: { password: expectedPassword },
    }, app);
    assert.equal(check.status, 200, check.text);
    assert.equal(check.json.same, true, `exact password mismatch for ${saved.name}`);

    const grants = vault.json.grants.filter(g => g.item === saved.id);
    assert.equal(grants.length, 1, `expected 1 grant for ${saved.name}`);
    assert.deepEqual(grants[0].who, { bot: botId });
    assert.equal(grants[0].how, "ask");
  }

  // 4. Verify encrypted exports are refused with code "encrypted_export".
  const bwEncrypted = path.join(exportDir, "bw-encrypted.json");
  fs.writeFileSync(bwEncrypted, JSON.stringify({
    encrypted: true,
    passwordProtected: true,
    salt: "fake",
    kdfType: 0,
    kdfIterations: 600000,
    encKeyValidation_DO_NOT_EDIT: "2.fake",
    data: "2.fake",
  }));
  const encRes = await ask("POST", `${IMPORT}/read`, { path: bwEncrypted }, app);
  assert.equal(encRes.status, 400, encRes.text);
  assert.equal(encRes.json.code, "encrypted_export");
  assert.equal(encRes.json.source, "bitwarden");

  const protonPgp = path.join(exportDir, "proton-encrypted.pgp");
  fs.writeFileSync(protonPgp, "-----BEGIN PGP MESSAGE-----\nfake-pgp-block\n-----END PGP MESSAGE-----\n");
  const pgpRes = await ask("POST", `${IMPORT}/read`, { path: protonPgp }, app);
  assert.equal(pgpRes.status, 400, pgpRes.text);
  assert.equal(pgpRes.json.code, "encrypted_export");
  assert.equal(pgpRes.json.source, "proton-pass");

  // 5. Verify unauthenticated local caller is refused.
  const unauth = await ask("POST", `${IMPORT}/read`, { path: exportFile });
  assert.equal(unauth.status, 403, unauth.text);

  // 6. Verify a paired desktop calling over the relay is refused on all import routes.
  if (hasWire()) {
    const link = readJSON(path.join(box.home, "run", "link.json"));
    const address = relayAddress(Buffer.from(link.secret, "base64url"));
    // (A computer alone stays off the relay until a code to add another runs.)
    const code = await ask("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(code.status, 201, code.text);
    await until(() => fixture.relay.has(address), "box did not connect to fixture relay", 20000);
    const desktop = await relayDesktop(t, fixture.relay, box, ask, Buffer.alloc(32, 83), 511, "Import desktop");
    for (const [route, body] of [
      [`${IMPORT}/read`, { path: exportFile }],
      [`${IMPORT}/add`, { token: "imp_relay", ids: ["i_1"] }],
      [`${IMPORT}/forget`, { token: "imp_relay" }],
    ]) {
      const overRelay = await desktop.ask("POST", route, body);
      assert.equal(overRelay.status, 403, `${route} over relay should be 403`);
      assert.equal(overRelay.json.code, "local_only");
      assert.equal(overRelay.json.message, "Import files are read only on the computer where they live, never over the relay or SSH.");
      assert.equal(overRelay.json.items, undefined);
      assert.equal(overRelay.json.token, undefined);
    }
  }

  // 7. Verify no password ever appeared in Vault activity or box logs.
  const activity = await ask("GET", `${VAULT}/activity`, undefined, app);
  assert.equal(activity.status, 200, activity.text);
  assertNoSecrets(activity.text, "kuvo/vault/activity");
  if (typeof proc.log === "string") {
    assertNoSecrets(proc.log, "box process log");
  }
  const logDir = path.join(box.home, "logs");
  if (fs.existsSync(logDir)) {
    for (const file of fs.readdirSync(logDir)) {
      const full = path.join(logDir, file);
      if (fs.statSync(full).isFile()) {
        assertNoSecrets(fs.readFileSync(full, "utf8"), `log file ${file}`);
      }
    }
  }
});
