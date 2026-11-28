import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { parseConfig } from "../src/config.ts";
import { Db } from "../src/db.ts";
import { ResendMailer } from "../src/mail.ts";
import { dataFolder, signIn, testEnv, useService } from "./http.ts";

useService();

const ACCOUNT_DIR = join(dirname(fileURLToPath(import.meta.url)), "..");
/** age and age-keygen: AGE_BIN names age (age-keygen beside it), or both are on PATH. */
const AGE = process.env.AGE_BIN || "age";
const AGE_KEYGEN = process.env.AGE_BIN ? join(dirname(process.env.AGE_BIN), "age-keygen") : "age-keygen";
const ageMissing = spawnSync(AGE, ["--version"]).error ? "age isn't installed (set AGE_BIN or put age on PATH)" : false;

describe("backups", () => {
  it("the backup command produces a file that restores", { skip: ageMissing }, async () => {
    await signIn("kept@example.com");
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-backup-"));
    try {
      const keyFile = join(scratch, "key.txt");
      const keygen = spawnSync(AGE_KEYGEN, ["-o", keyFile], { encoding: "utf8" });
      assert.equal(keygen.status, 0, keygen.stderr);
      const recipient = readFileSync(keyFile, "utf8").match(/public key: (age1[0-9a-z]+)/)![1]!;
      const backups = join(scratch, "backups");
      mkdirSync(backups);
      // An older backup beyond BACKUP_KEEP is removed.
      writeFileSync(join(backups, "kuvo-account-20200101T000000Z.sqlite.age"), "old");

      // The real command, as cron runs it, while the service has the database open.
      const run = spawnSync(process.execPath, ["--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/backup.ts"], {
        cwd: ACCOUNT_DIR,
        encoding: "utf8",
        env: { PATH: process.env.PATH, DATA_DIR: dataFolder(), BACKUP_DIR: backups, BACKUP_AGE_RECIPIENT: recipient, BACKUP_KEEP: "1", AGE_BIN: AGE },
      });
      assert.equal(run.status, 0, run.stderr);
      const file = run.stdout.trim();
      assert.deepEqual(readdirSync(backups), [file.split("/").pop()]);
      // Encrypted: no plain SQLite header, and no plain copy left beside the database.
      assert.notEqual(readFileSync(file).subarray(0, 15).toString(), "SQLite format 3");
      assert.deepEqual(readdirSync(dataFolder()).filter((f) => f.startsWith(".backup")), []);

      const restored = join(scratch, "account.sqlite");
      const decrypt = spawnSync(AGE, ["-d", "-i", keyFile, "-o", restored, file], { encoding: "utf8" });
      assert.equal(decrypt.status, 0, decrypt.stderr);
      const db = new DatabaseSync(restored, { readOnly: true });
      try {
        assert.deepEqual({ ...db.prepare("PRAGMA integrity_check").get() }, { integrity_check: "ok" });
        assert.deepEqual({ ...db.prepare("SELECT email FROM accounts").get() }, { email: "kept@example.com" });
        assert.equal((db.prepare("PRAGMA user_version").get() as { user_version: number }).user_version, 2);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("the backup command refuses without a public key to encrypt to", () => {
    const run = spawnSync(process.execPath, ["--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/backup.ts"], {
      cwd: ACCOUNT_DIR,
      encoding: "utf8",
      env: { PATH: process.env.PATH, DATA_DIR: dataFolder(), BACKUP_DIR: join(dataFolder(), "b") },
    });
    assert.equal(run.status, 1);
    assert.match(run.stderr, /BACKUP_AGE_RECIPIENT is missing/);
  });
});

describe("mail through Resend", () => {
  it("a mail goes to Resend's API with the key and the configured sender; a refusal is an error", async () => {
    const received: { auth?: string; body: any }[] = [];
    let status = 200;
    const server = createServer(async (req, res) => {
      const chunks: Buffer[] = [];
      for await (const c of req) chunks.push(c as Buffer);
      received.push({ auth: req.headers.authorization, body: JSON.parse(Buffer.concat(chunks).toString()) });
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(status === 200 ? { id: "email_1" } : { message: "invalid from" }));
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    try {
      const endpoint = `http://127.0.0.1:${(server.address() as AddressInfo).port}/emails`;
      const mailer = new ResendMailer("re_test_not_a_real_key", "Kuvo <no-reply@mail.kuvo.run>", endpoint);
      await mailer.send({ to: "ada@example.com", subject: "Hello", text: "Body" });
      assert.deepEqual(received[0], {
        auth: "Bearer re_test_not_a_real_key",
        body: { from: "Kuvo <no-reply@mail.kuvo.run>", to: ["ada@example.com"], subject: "Hello", text: "Body" },
      });
      status = 422;
      await assert.rejects(mailer.send({ to: "ada@example.com", subject: "Hello", text: "Body" }), /Resend refused the mail: 422/);
    } finally {
      server.close();
    }
  });
});

describe("settings", () => {
  it("missing or weak settings stop the service from starting, each named", () => {
    assert.throws(
      () => parseConfig(testEnv({ SIGNIN_SECRET: "short", MAILER: "resend", CREEM_PRODUCTS: "starter_monthly=prod_a,pro_monthly=prod_a", PUBLIC_BASE_URL: "http://kuvo.run" })),
      (error: Error) =>
        /SIGNIN_SECRET must be at least 32/.test(error.message) &&
        /RESEND_API_KEY is missing/.test(error.message) &&
        /CREEM_PRODUCTS is missing licence_yearly/.test(error.message) &&
        /one Creem product twice/.test(error.message) &&
        /PUBLIC_BASE_URL must be https/.test(error.message),
    );
    const config = parseConfig(testEnv({ DISPUTES_PAUSE_PER_DAY: "5" }));
    assert.equal(config.thresholds.disputesPerDay, 5);
    assert.equal(config.thresholds.checkoutsPerHour, 10);
  });
});

describe("migrations", () => {
  it("a database from slices 1–2 is migrated in place, keeping its people", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", "0001_init.sql"), "utf8"));
      old.exec(`PRAGMA user_version = 1;
        INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'old@example.com', 1);
        INSERT INTO signup_sources (account_id, ip_hash, created_at) VALUES ('acc_1', 'h', 1);
        INSERT INTO pauses (id, kind, reason, started_at) VALUES ('pau_a', 'admin', 'by hand', 1), ('pau_s', 'signup_spike', 'spike', 2);
        INSERT INTO waitlist (email, plan, created_at) VALUES ('wait@example.com', 'pro', 5);`);
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, 2);
        assert.equal(db.get<{ email: string }>("SELECT email FROM accounts")?.email, "old@example.com");
        assert.deepEqual(db.all<{ id: string }>("SELECT id FROM pauses").map((r) => r.id), ["pau_a"]);
        assert.equal(db.get<{ confirmed_at: number }>("SELECT confirmed_at FROM waitlist")?.confirmed_at, 5);
        assert.equal(db.get<{ n: number }>("SELECT COUNT(*) AS n FROM sqlite_master WHERE name = 'signup_sources'")?.n, 0);
        assert.equal(db.get<{ journal_mode: string }>("PRAGMA journal_mode")?.journal_mode, "wal");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
