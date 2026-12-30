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
import { createService, type Service } from "../src/app.ts";
import { ProviderRegistry } from "../src/providers.ts";
import { ConfigError, creemSetupProblem, parseConfig } from "../src/config.ts";
import { CreemClient, signatureValid } from "../src/creem.ts";
import { Hasher } from "../src/crypto.ts";
import { Db, databasePath } from "../src/db.ts";
import type { Deps } from "../src/deps.ts";
import { createHttpServer } from "../src/http.ts";
import { noHumanCheck } from "../src/human-check.ts";
import { ResendMailer } from "../src/mail.ts";
import { clock, creem, dataFolder, db as liveDb, mail, sign, signIn, testEnv, useService } from "./http.ts";

useService();

it("a connection the host can't take in leaves the service running, and no address to listen on still ends the start", () => {
  const service = {} as Service;
  const up = createHttpServer(service, { trustProxy: true });
  Object.defineProperty(up, "listening", { value: true });
  assert.doesNotThrow(() => up.emit("error", new Error("accept ENFILE")));
  assert.throws(() => createHttpServer(service, { trustProxy: true }).emit("error", new Error("listen EADDRINUSE")), /EADDRINUSE/);
});

const ACCOUNT_DIR = join(dirname(fileURLToPath(import.meta.url)), "..");
const MIGRATIONS = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).length;

/** What a service opened on a restored copy runs on, with the same settings as the one backed up. */
function restoredDeps(): Omit<Deps, "db"> {
  const config = parseConfig(testEnv({ CREEM_MODE: "live" }));
  return {
    clock,
    mailer: mail,
    config,
    hasher: new Hasher(config.signinSecret),
    providers: new ProviderRegistry([]),
    creem: new CreemClient(creem().base, config.creem.apiKey),
    humanCheck: noHumanCheck,
  };
}
/** age and age-keygen: AGE_BIN names age (age-keygen beside it), or both are on PATH. */
const AGE = process.env.AGE_BIN || "age";
const AGE_KEYGEN = process.env.AGE_BIN ? join(dirname(process.env.AGE_BIN), "age-keygen") : "age-keygen";
const ageMissing = spawnSync(AGE, ["--version"]).error ? "age isn't installed (set AGE_BIN or put age on PATH)" : false;

describe("backups", () => {
  it("the backup command produces a file that restores", { skip: ageMissing }, async () => {
    const token = await signIn("kept@example.com");
    const sample = "private message waiting for delivery";
    liveDb().run("INSERT INTO feedback (id,body,next_attempt,expires) VALUES ('test',?,?,?)", sample, clock.now(), clock.now() + 60000);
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

      // The restore drill, as README.md's steps: decrypt into a fresh data folder, open it as the
      // service does, and the person signed in before the backup still is.
      const restoredDir = join(scratch, "restored");
      mkdirSync(restoredDir);
      const restored = databasePath(restoredDir);
      const decrypt = spawnSync(AGE, ["-d", "-i", keyFile, "-o", restored, file], { encoding: "utf8" });
      assert.equal(decrypt.status, 0, decrypt.stderr);
      assert.equal(readFileSync(restored).includes(sample), false);
      assert.equal(liveDb().get<{ body: string }>("SELECT body FROM feedback")?.body, sample);
      const db = new Db(restored);
      assert.deepEqual(db.all("SELECT * FROM feedback"), []);
      try {
        assert.equal(db.get<{ integrity_check: string }>("PRAGMA integrity_check")?.integrity_check, "ok");
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        const service = await createService({ ...restoredDeps(), db });
        const me = await service.handle(new Request("http://account.local/v1/me", { headers: { authorization: `Bearer ${token}` } }), "127.0.0.1");
        assert.equal(me.status, 200);
        assert.equal(((await me.json()) as any).account.email, "kept@example.com");
        // And it takes writes.
        assert.equal(db.run("UPDATE sales_settings SET capacity_units = 1 WHERE id = 1"), 1);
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
      // A list's mail: its HTML and List-Unsubscribe headers go too.
      const headers = { "List-Unsubscribe": "<https://api.kuvo.run/v1/unsubscribe?token=t>", "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" };
      await mailer.send({ to: "ada@example.com", subject: "Kuvo is out", text: "Body", html: "<p>Body</p>", headers });
      assert.deepEqual(received[1]!.body, { from: "Kuvo <no-reply@mail.kuvo.run>", to: ["ada@example.com"], subject: "Kuvo is out", text: "Body", html: "<p>Body</p>", headers });
      status = 422;
      await assert.rejects(mailer.send({ to: "ada@example.com", subject: "Hello", text: "Body" }), { status: 422, kind: "refused" });
    } finally {
      server.close();
    }
  });
});

describe("settings", () => {
  it("accepts a 28-character Creem webhook secret for checkout and signed events", () => {
    const secret = "whsec_0123456789abcdef012345";
    const { creem } = parseConfig(testEnv({ CREEM_WEBHOOK_SECRET: secret }));
    assert.equal(creemSetupProblem(creem, "sandbox"), null);
    assert.ok(signatureValid("{}", sign("{}", secret), creem.webhookSecret));
  });

  it("requires whsec_ followed by at least 16 characters for a supplied Creem webhook secret", () => {
    const { creem } = parseConfig(testEnv({ CREEM_WEBHOOK_SECRET: "whsec_" + "a".repeat(16) }));
    assert.equal(creemSetupProblem(creem, "sandbox"), null);
    for (const value of ["short", "a".repeat(32), "whsec_" + "a".repeat(15), "whsec_01234567 89abcdef"]) {
      assert.throws(() => parseConfig(testEnv({ CREEM_WEBHOOK_SECRET: value })),
        (error: unknown) => error instanceof ConfigError && /CREEM_WEBHOOK_SECRET.*whsec_.*16/.test(error.message));
      assert.ok(creemSetupProblem({ ...creem, webhookSecret: value }, "licence"));
      assert.equal(signatureValid("{}", sign("{}", value), value), false);
    }
  });

  it("missing or weak settings stop the service from starting, each named", () => {
    assert.throws(
      () => parseConfig(testEnv({ SIGNIN_SECRET: "s".repeat(31), ADMIN_KEY: "a".repeat(31), MAILER: "resend",
        CREEM_PRODUCTS: "starter_monthly=prod_a,pro_monthly=prod_a", PUBLIC_BASE_URL: "http://kuvo.run" })),
      (error: Error) =>
        /SIGNIN_SECRET must be at least 32/.test(error.message) &&
        /ADMIN_KEY must be at least 32/.test(error.message) &&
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
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        assert.equal(db.get<{ email: string }>("SELECT email FROM accounts")?.email, "old@example.com");
        assert.deepEqual(db.all<{ id: string }>("SELECT id FROM pauses").map((r) => r.id), ["pau_a"]);
        assert.deepEqual({ ...db.get<object>("SELECT email, plan, created_at FROM waitlist") }, { email: "wait@example.com", plan: "pro", created_at: 5 });
        assert.equal(db.get<{ n: number }>("SELECT COUNT(*) AS n FROM sqlite_master WHERE name = 'signup_sources'")?.n, 0);
        assert.equal(db.get<{ journal_mode: string }>("PRAGMA journal_mode")?.journal_mode, "wal");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("grants made before the count went to ten keep their rows and the holds, checkouts and subscriptions that name them", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      old.exec("PRAGMA foreign_keys = ON");
      const before = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).sort().slice(0, 9);
      for (const file of before) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      old.exec(`PRAGMA user_version = 9;
        INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'owner@example.com', 1);
        INSERT INTO grants (id, email, plan, count, note, created_at, revoked_at) VALUES ('grt_1', 'owner@example.com', 'pro', 3, 'n', 2, NULL);
        INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, state, grant_id) VALUES ('hld_1', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'sold', 'grt_1');
        INSERT INTO checkouts (request_id, creem_checkout_id, account_id, kind, hold_id, plan, billing, ip_hash, created_at, grant_id)
          VALUES ('hld_1', 'grant_hld_1', 'acc_1', 'sandbox', 'hld_1', 'pro', 'monthly', '', 3, 'grt_1');
        INSERT INTO subscriptions (id, account_id, request_id, kind, product_id, status, period_start, period_end, checked_at, created_at, grant_id)
          VALUES ('grs_1', 'acc_1', 'hld_1', 'sandbox', 'prod_pro_monthly', 'active', 3, 5, 3, 3, 'grt_1');`);
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        assert.deepEqual({ ...db.get<object>("SELECT id, email, plan, count, note, created_at, revoked_at FROM grants") },
          { id: "grt_1", email: "owner@example.com", plan: "pro", count: 3, note: "n", created_at: 2, revoked_at: null });
        assert.equal(db.get<{ grant_id: string }>("SELECT grant_id FROM holds WHERE id = 'hld_1'")?.grant_id, "grt_1");
        assert.equal(db.get<{ grant_id: string }>("SELECT grant_id FROM subscriptions WHERE id = 'grs_1'")?.grant_id, "grt_1");
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
        db.run("INSERT INTO grants (id, email, plan, count, created_at) VALUES ('grt_10', 'a@example.com', 'max', 10, 6)");
        assert.throws(() => db.run("INSERT INTO grants (id, email, plan, count, created_at) VALUES ('grt_11', 'a@example.com', 'max', 11, 6)"));
        // The references still hold: a hold can't name a grant that isn't there.
        assert.throws(() => db.run("INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, grant_id) VALUES ('hld_2', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'grt_none')"));
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("rentals made before providers keep every column, name boat, and boat's alarms become its own pauses", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      old.exec("PRAGMA foreign_keys = ON");
      const before = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).sort().slice(0, 10);
      for (const file of before) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      old.exec(`PRAGMA user_version = 10;
        INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'owner@example.com', 1);
        INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, state) VALUES
          ('hld_1', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'sold'), ('hld_2', 'acc_1', 'max', 'yearly', 4, 3, 4, 'sold');
        INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at) VALUES
          ('sbx_1', 'acc_1', 'hld_1', 'pro', 'monthly', 2, 'live', 0, 5), ('sbx_2', 'acc_1', 'hld_2', 'max', 'yearly', 4, 'ended', 0, 5);
        INSERT INTO rentals (sandbox_id, machine_id, create_body, create_started, claim_hash, claim_until, guest_key, guest_nonce,
          joined_at, setup_id, phase, stopped_at, demand, demand_revision, heart_at, deadline, deadline_revision, refreshed,
          retry_at, ended_at, reminder_day, erase_requested, deleted_at, deadline_wake_revision) VALUES
          ('sbx_1', 'bx_live', '{"size":"default","ttl":7200,"attempt":"a1"}', 1, 'h', 9, 'key1', 41, 6, 'set_1', 'ready', NULL, 1, 3, 7, 8, 2, 0, 0, NULL, -1, 0, NULL, 2),
          ('sbx_2', 'bx_gone', NULL, 1, NULL, NULL, 'key2', 5, 6, 'set_1', 'deleted', 6, 0, 0, NULL, NULL, 0, 0, 0, 6, 2, 1, 7, -1);
        INSERT INTO pauses (id, kind, reason, started_at, ended_at) VALUES
          ('pau_admin', 'admin', 'by hand', 1, NULL), ('pau_bal', 'boat_balance', 'low', 2, NULL),
          ('pau_ref', 'boat_refused', 'no', 3, 4), ('pau_st', 'boat_starts', 'near', 5, NULL);`);
      const rentalsBefore = old.prepare("SELECT * FROM rentals ORDER BY sandbox_id").all();
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        const after = db.all<Record<string, unknown>>("SELECT * FROM rentals ORDER BY sandbox_id");
        // Columns added by later migrations are left out.
        assert.deepEqual(after.map(({ provider, is_main, erase_held_at, erase_hold_mailed, handover_until, handover_asked_at, failure, failure_detail, failed_at, making_since, refund, refund_payments, refund_retry_at, refund_tries, refunded_at, ...rest }) => ({ ...rest })), rentalsBefore.map((r) => ({ ...r, can_cancel: 0, join_alerted: 0 })), "every column kept");
        assert.deepEqual(after.map((r) => r.provider), ["boat", "boat"]);
        assert.deepEqual(db.all<{ provider: string }>("SELECT provider FROM holds ORDER BY id").map((r) => r.provider), ["boat", "boat"]);
        assert.deepEqual(db.all<{ id: string }>("SELECT id FROM pauses").map((r) => r.id), ["pau_admin"]);
        assert.deepEqual(db.all("SELECT id, provider, kind, reason, started_at, ended_at FROM provider_pauses ORDER BY id").map((r) => ({ ...(r as object) })), [
          { id: "pau_bal", provider: "boat", kind: "balance", reason: "low", started_at: 2, ended_at: null },
          { id: "pau_ref", provider: "boat", kind: "refused", reason: "no", started_at: 3, ended_at: 4 },
          { id: "pau_st", provider: "boat", kind: "rate_limit", reason: "near", started_at: 5, ended_at: null },
        ]);
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
        // One live rental per machine within a provider; a deleted rental's machine id may come back.
        db.run("INSERT INTO accounts (id, email, created_at) VALUES ('acc_2', 'two@example.com', 1)");
        db.run("INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, state, provider) VALUES ('hld_3', 'acc_2', 'pro', 'monthly', 2, 3, 4, 'sold', 'other')");
        db.run("INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at) VALUES ('sbx_3', 'acc_2', 'hld_3', 'pro', 'monthly', 2, 'live', 0, 5)");
        assert.throws(() => db.run("INSERT INTO rentals (sandbox_id, provider, machine_id) VALUES ('sbx_3', 'boat', 'bx_live')"), /UNIQUE/);
        db.run("INSERT INTO rentals (sandbox_id, provider, machine_id) VALUES ('sbx_3', 'other', 'bx_live')");
        db.run("UPDATE rentals SET provider = 'boat', machine_id = 'bx_gone' WHERE sandbox_id = 'sbx_3'");
        assert.throws(() => db.run("INSERT INTO provider_pauses (id, provider, kind, reason, started_at) VALUES ('pau_x', 'boat', 'balance', 'again', 9)"), /UNIQUE/, "one open alarm of a kind per provider");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("sandboxes made before a checkout could buy several keep every column, their rentals and the holds naming them", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      old.exec("PRAGMA foreign_keys = ON");
      const before = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).sort().slice(0, 12);
      for (const file of before) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      old.exec(`PRAGMA user_version = 12;
        INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'owner@example.com', 1);
        INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, state, provider) VALUES
          ('hld_1', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'sold', 'boat'), ('hld_2', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'sold', 'boat');
        INSERT INTO checkouts (request_id, creem_checkout_id, account_id, kind, hold_id, plan, billing, ip_hash, created_at)
          VALUES ('hld_1', 'ch_1', 'acc_1', 'sandbox', 'hld_1', 'pro', 'monthly', '', 3);
        INSERT INTO subscriptions (id, account_id, request_id, kind, product_id, status, period_start, period_end, checked_at, created_at)
          VALUES ('sub_1', 'acc_1', 'hld_1', 'sandbox', 'prod_pro_monthly', 'active', 3, 5, 3, 3);
        INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at, ended_at,
          subscription_id, pending_plan, pending_billing, pending_from, ended_reason) VALUES
          ('sbx_1', 'acc_1', 'hld_1', 'pro', 'monthly', 2, 'ended', 1, 5, 6, 'sub_1', 'max', 'yearly', 7, 'plan_ended');
        INSERT INTO rentals (sandbox_id, provider, machine_id, guest_key, phase) VALUES ('sbx_1', 'boat', 'bx_1', 'key1', 'export');
        UPDATE holds SET resumes = 'sbx_1' WHERE id = 'hld_2';`);
      const sandboxesBefore = old.prepare("SELECT * FROM sandboxes").all();
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        assert.deepEqual(db.all("SELECT * FROM sandboxes").map((r) => ({ ...(r as object) })), sandboxesBefore.map((r) => ({ ...r, licence_kept: 0, ends_at: null })));
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
        assert.deepEqual(db.all<{ quantity: number }>("SELECT quantity FROM holds ORDER BY id").map((r) => r.quantity), [1, 1]);
        assert.equal(db.get<{ machine_id: string }>("SELECT machine_id FROM rentals WHERE sandbox_id = 'sbx_1'")?.machine_id, "bx_1");
        // A hold and a subscription may now each have several; the references still hold.
        db.run(`INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at, subscription_id)
          VALUES ('sbx_2', 'acc_1', 'hld_1', 'pro', 'monthly', 2, 'live', 0, 8, 'sub_1')`);
        assert.throws(() => db.run(`INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at)
          VALUES ('sbx_3', 'acc_1', 'hld_none', 'pro', 'monthly', 2, 'live', 0, 8)`), /FOREIGN KEY/);
        assert.throws(() => db.run("UPDATE holds SET quantity = 11 WHERE id = 'hld_1'"), /CHECK/);
        assert.throws(() => db.run("DELETE FROM sandboxes WHERE id = 'sbx_1'"), /FOREIGN KEY/, "its rental still names it");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("rentals before main handover keep their identity and get a fresh export window", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      old.exec("PRAGMA foreign_keys = ON");
      const before = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).sort().slice(0, 13);
      for (const file of before) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      old.exec(`PRAGMA user_version = 13;
        INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'owner@example.com', 1);
        INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, state, provider) VALUES ('hld_1', 'acc_1', 'pro', 'monthly', 2, 3, 4, 'sold', 'boat');
        INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at, ended_at, ended_reason)
          VALUES ('sbx_1', 'acc_1', 'hld_1', 'pro', 'monthly', 2, 'ended', 0, 5, 6, 'plan_ended');
        INSERT INTO rentals (sandbox_id, provider, machine_id, guest_key, phase, ended_at) VALUES ('sbx_1', 'boat', 'bx_1', 'key1', 'export', 6);`);
      const rentalsBefore = old.prepare("SELECT * FROM rentals").all();
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        const after = db.all<Record<string, unknown>>("SELECT * FROM rentals").map((r) => ({ ...r }));
        assert.deepEqual(after.map(({ is_main, erase_held_at, erase_hold_mailed, handover_until, handover_asked_at, failure, failure_detail, failed_at, making_since, refund, refund_payments, refund_retry_at, refund_tries, refunded_at, ...rest }) => rest), rentalsBefore.map((r) => ({ ...r, can_cancel: 0, join_alerted: 0, ended_at: null, phase: "sleeping" })));
        assert.deepEqual(after.map(({ is_main, erase_held_at, erase_hold_mailed, handover_until, handover_asked_at }) => ({ is_main, erase_held_at, erase_hold_mailed, handover_until, handover_asked_at })),
          [{ is_main: 0, erase_held_at: null, erase_hold_mailed: 0, handover_until: null, handover_asked_at: null }], "never started to hand main over");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("single opt-in: entries still waiting for their confirmation link count, with their place, and the links' columns go", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = join(scratch, "account.sqlite");
      const old = new DatabaseSync(path);
      const before = readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => f.endsWith(".sql")).sort().slice(0, 4);
      for (const file of before) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      old.exec(`PRAGMA user_version = 4;
        INSERT INTO waitlist (email, plan, created_at, confirmed_at, confirm_hash, confirm_sent_at, pending_plan) VALUES
          ('done@example.com', 'pro', 1, 2, NULL, NULL, NULL),
          ('pending@example.com', 'starter', 3, NULL, 'h1', 3, 'starter'),
          ('asked@example.com', 'starter', 4, 4, 'h2', 5, 'max');
        INSERT INTO release_lists (email, list, created_at, confirmed_at, confirm_hash, confirm_sent_at) VALUES
          ('done@example.com', 'launch', 1, 2, NULL, NULL),
          ('pending@example.com', 'launch', 3, NULL, 'h3', 3),
          ('pending@example.com', 'windows', 4, NULL, 'h4', 4);`);
      old.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        // Everyone counts, in the same order; a plan only asked for from the website isn't taken.
        assert.deepEqual(
          db.all("SELECT * FROM waitlist ORDER BY position").map((r) => ({ ...(r as object) })),
          [
            { position: 1, email: "done@example.com", plan: "pro", created_at: 1, notified_at: null, failures: 0, retry_at: null },
            { position: 2, email: "pending@example.com", plan: "starter", created_at: 3, notified_at: null, failures: 0, retry_at: null },
            { position: 3, email: "asked@example.com", plan: "starter", created_at: 4, notified_at: null, failures: 0, retry_at: null },
          ],
        );
        assert.deepEqual(
          db.all("SELECT * FROM release_lists ORDER BY email, list").map((r) => ({ ...(r as object) })),
          [
            { email: "done@example.com", list: "launch", created_at: 1 },
            { email: "pending@example.com", list: "launch", created_at: 3 },
            { email: "pending@example.com", list: "windows", created_at: 4 },
          ],
        );
        // Still one entry per address and list.
        assert.throws(() => db.run("INSERT INTO release_lists (email, list, created_at) VALUES ('done@example.com', 'launch', 9)"));
        // A new waitlist entry still goes at the back.
        db.run("INSERT INTO waitlist (email, plan, created_at) VALUES ('new@example.com', 'max', 9)");
        assert.equal(db.get<{ position: number }>("SELECT position FROM waitlist WHERE email = 'new@example.com'")?.position, 4);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});

describe("migration order", () => {
  const files = () => readdirSync(join(ACCOUNT_DIR, "migrations")).filter((f) => /^\d{4}_.*\.sql$/.test(f)).sort();
  /** The one migration named `NNNN_<name>.sql`, whatever its number. */
  const named = (name: string) => {
    const found = files().filter((f) => f.slice(5) === `${name}.sql`);
    assert.equal(found.length, 1, `one migration named ${name}`);
    return found[0]!;
  };
  const columns = (db: Db, table: string) => db.all<{ name: string }>(`PRAGMA table_info(${table})`).map((c) => c.name);
  const schema = (db: Db) => db.all<{ sql: string }>("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").map((r) => ({ ...r }));

  /** A database file with `applied` run in order and user_version at their count. */
  function built(scratch: string, applied: string[]): string {
    const path = join(scratch, "account.sqlite");
    const old = new DatabaseSync(path);
    old.exec("PRAGMA foreign_keys = ON");
    for (const file of applied) old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
    old.exec(`PRAGMA user_version = ${applied.length};
      INSERT INTO accounts (id, email, created_at) VALUES ('acc_1', 'owner@example.com', 1);`);
    old.close();
    return path;
  }

  it("adding owner settings preserves the previous database and keeps new rentals off", async () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-owner-migrate-"));
    try {
      const path = built(scratch, files().slice(0, files().indexOf(named("owner_settings"))));
      const old = new DatabaseSync(path);
      old.exec("INSERT INTO feedback_receipts VALUES ('opaque', 1000)");
      // Compare immediately around this migration. Later migrations change existing tables.
      const before = old.prepare("SELECT name, sql FROM sqlite_schema ORDER BY name").all();
      old.exec(readFileSync(join(ACCOUNT_DIR, "migrations", named("owner_settings")), "utf8"));
      assert.deepEqual(old.prepare("SELECT name, sql FROM sqlite_schema WHERE name <> 'owner_settings' ORDER BY name").all(), before);
      old.exec(`PRAGMA user_version = ${files().indexOf(named("owner_settings")) + 1}`);
      old.close();
      const db = new Db(path);
      try {
        assert.ok(db.get("SELECT 1 FROM feedback_receipts WHERE id='opaque'"));
        assert.ok(db.get("SELECT 1 FROM accounts WHERE email='owner@example.com'"));
        assert.deepEqual(db.all("SELECT * FROM owner_settings"), []);
        await createService({ ...restoredDeps(), db });
        assert.ok(db.get("SELECT 1 FROM owner_settings WHERE new_rentals = 'off'"));
        assert.throws(() => db.run("UPDATE owner_settings SET new_rentals = 'unknown'"));
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("an outstanding sign-in code still works when network limits are added", async () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-signin-migrate-"));
    try {
      const path = built(scratch, files().slice(0, files().indexOf(named("signin_network"))));
      const original = new DatabaseSync(path);
      const deps = restoredDeps();
      original.prepare(`INSERT INTO signin_challenges(id,email,code_hmac,idempotency_key,created_at,expires_at)
        VALUES ('chl_before','owner@example.com',?,'request-before-migration',?,?)`)
        .run(deps.hasher.hmac("code", "chl_before:ABCDEFGH"), clock.now(), clock.now() + 60_000);
      original.close();
      const db = new Db(path);
      try {
        const service = await createService({ ...deps, db });
        const reply = await service.handle(new Request("http://account.local/v1/signin/verify", {
          method: "POST", headers: { "content-type": "application/json" },
          body: JSON.stringify({ challengeId: "chl_before", code: "ABCDEFGH" }),
        }), "127.0.0.1");
        assert.equal(reply.status, 200);
        assert.equal(db.get<{ account_id: string }>("SELECT account_id FROM sessions")?.account_id, "acc_1");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("at 34, neither an unpaid invoice nor a backdated export is proof for a lease or deletion", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, files().slice(0, 34));
      const old = new DatabaseSync(path);
      old.exec(`INSERT INTO holds(id,account_id,plan,billing,units,created_at,expires_at,state)
          VALUES ('hold','acc_1','starter','monthly',1,1,5,'sold'),('retry','acc_1','starter','monthly',1,1,5,'expired');
        INSERT INTO checkouts(request_id,creem_checkout_id,account_id,kind,hold_id,plan,billing,ip_hash,created_at)
          SELECT id, 'co_' || id, account_id, 'sandbox', id, plan, billing, '', created_at FROM holds;
        INSERT INTO subscriptions(id,account_id,request_id,kind,product_id,status,period_start,period_end,checked_at,created_at,paid)
          SELECT 'sub_' || id, account_id, id, 'sandbox', 'starter', 'past_due', 10, 100, 11, 1, 1 FROM holds;
        INSERT INTO sandboxes(id,account_id,hold_id,subscription_id,plan,billing,units,state,over_capacity,created_at,ended_at,ended_reason)
          VALUES ('disk','acc_1','hold','sub_hold','starter','monthly',1,'ended',0,1,20,'plan_ended');
        INSERT INTO rentals(sandbox_id, phase, machine_id, ended_at, erase_requested)
          VALUES ('disk','deleting','machine',20,1);
        UPDATE subscriptions SET status='unpaid' WHERE id='sub_hold';`);
      old.close();
      const db = new Db(path);
      try {
        assert.deepEqual(db.all<object>("SELECT period_end FROM subscriptions ORDER BY id").map(row => ({ ...row })),
          [{period_end:null}, {period_end:null}]);
        assert.deepEqual({...db.get<object>("SELECT ended_at,erase_requested FROM rentals")}, {ended_at:null,erase_requested:0});
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
      } finally { db.close(); }
    } finally { rmSync(scratch, {recursive:true, force:true}); }
  });

  it("an upgrade removes only waitlist entries that predate a confirmed sandbox purchase, once", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, files().slice(0, 36));
      const old = new DatabaseSync(path);
      // 'later' joined at 30, after payment at 20 but before deferred delivery at 40.
      old.exec(`INSERT INTO grants(id,email,plan,count,created_at) VALUES ('gift','grant@example.com','starter',1,1);
        INSERT INTO accounts(id,email,created_at) VALUES ('grant','grant@example.com',1), ('failed','failed@example.com',1),
          ('later','later@example.com',1), ('deferred','deferred@example.com',1);
        INSERT INTO waitlist(email,plan,created_at) SELECT email,'pro',CASE WHEN id='later' THEN 30 ELSE 10 END FROM accounts;
        INSERT INTO holds(id,account_id,plan,billing,units,created_at,expires_at,state,ended_at,grant_id)
          SELECT id,id,'starter','monthly',1,1,5,CASE WHEN id IN ('failed','deferred') THEN 'expired' ELSE 'sold' END,
            CASE WHEN id='later' THEN 40 ELSE 20 END,CASE WHEN id='grant' THEN 'gift' END FROM accounts;
        INSERT INTO checkouts(request_id,creem_checkout_id,account_id,kind,hold_id,plan,billing,ip_hash,created_at,grant_id)
          SELECT id,'co_' || id,account_id,'sandbox',id,plan,billing,'',created_at,grant_id FROM holds;
        INSERT INTO subscriptions(id,account_id,request_id,kind,product_id,status,period_end,checked_at,created_at,grant_id)
          SELECT 'sub_' || id,account_id,id,'sandbox','starter',CASE WHEN id='failed' THEN 'unpaid' ELSE 'active' END,
            CASE WHEN id<>'failed' THEN 100 END,40,20,grant_id FROM holds;`);
      old.close();
      const upgraded = new Db(path);
      try {
        assert.deepEqual(upgraded.all<{email: string}>("SELECT email FROM waitlist ORDER BY email").map(r => r.email),
          ["failed@example.com", "grant@example.com", "later@example.com"]);
        upgraded.run("INSERT INTO waitlist(email,plan,created_at) VALUES ('owner@example.com','starter',50)");
      } finally { upgraded.close(); }
      const reopened = new Db(path);
      try {
        assert.ok(reopened.get("SELECT 1 FROM waitlist WHERE email='owner@example.com'"));
      } finally { reopened.close(); }
    } finally { rmSync(scratch, { recursive: true, force: true }); }
  });

  it("before the first live sale, an old licence, checkout, portal and event stay with the test store", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, files().slice(0, files().indexOf(named("payment_stores"))));
      const old = new DatabaseSync(path);
      old.exec(`UPDATE accounts SET creem_customer_id='customer';
        INSERT INTO checkouts(request_id,creem_checkout_id,account_id,kind,billing,ip_hash,created_at)
          VALUES ('first','order_1','acc_1','licence','monthly','',1), ('open','order_2','acc_1','licence','yearly','',2);
        INSERT INTO subscriptions(id,account_id,request_id,kind,product_id,status,checked_at,created_at,paid)
          VALUES ('plan','acc_1','first','licence','old','active',1,1,1);
        INSERT INTO webhook_events VALUES ('event','checkout.completed',2)`);
      old.close();
      const db = new Db(path);
      try {
        assert.deepEqual({ ...db.get<object>("SELECT creem_test_customer_id,creem_live_customer_id FROM accounts") },
          { creem_test_customer_id: "customer", creem_live_customer_id: null });
        assert.equal(db.get<{n:number}>("SELECT COUNT(*) AS n FROM checkouts WHERE creem_mode='test'")?.n, 2);
        assert.ok(db.get("SELECT 1 FROM subscriptions WHERE id='plan' AND paid=1 AND status='active'"));
        assert.ok(db.get("SELECT 1 FROM webhook_events WHERE id='event' AND creem_mode='test'"));
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
      } finally { db.close(); }
    } finally { rmSync(scratch, { recursive: true, force: true }); }
  });

  it("every migration has its own number, since its position is what user_version counts", () => {
    const numbers = files().map((f) => f.slice(0, 4));
    assert.deepEqual(numbers.filter((n, i) => numbers.indexOf(n) !== i), [], "no number used twice");
    assert.deepEqual(numbers, numbers.map((_, i) => String(i + 1).padStart(4, "0")), "numbered 0001 on with no gaps");
  });

  it("the live database, at 15 with session_holder applied, takes main_handover_wake, the licence migrations, feedback, rental_failure and rental_refund", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, [...files().slice(0, 14), "0015_session_holder.sql"]);
      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        assert.ok(columns(db, "rentals").includes("handover_until"));
        for (const column of ["failure", "failure_detail", "failed_at", "making_since", "refund", "refund_payments", "refund_retry_at", "refund_tries", "refunded_at"]) assert.ok(columns(db, "rentals").includes(column), column);
        assert.ok(columns(db, "rentals").includes("handover_asked_at"));
        assert.ok(columns(db, "sessions").includes("setup_id"));
        assert.ok(columns(db, "subscriptions").includes("licence_reactivated"));
        assert.deepEqual(columns(db, "pending_licence_cancellations"), ["subscription_id"]);
        assert.equal(db.get<{ email: string }>("SELECT email FROM accounts")?.email, "owner@example.com");
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("at 25, a Small keeps the licence it was bought with, ended or not: its subscription may bring it back", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, files().slice(0, 25));
      const old = new DatabaseSync(path);
      old.exec("PRAGMA foreign_keys = OFF");
      for (const [id, plan, state] of [["small", "starter", "live"], ["ended", "starter", "ended"], ["medium", "pro", "live"]]) {
        old.exec(`INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at)
          VALUES ('${id}', 'acc', 'hold_${id}', '${plan}', 'monthly', 1, '${state}', 0, 1)`);
      }
      old.close();
      const db = new Db(path);
      try {
        assert.deepEqual(db.all<{ id: string }>("SELECT id FROM sandboxes WHERE licence_kept = 1").map((s) => s.id), ["small", "ended"]);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("at 18, an open pause for boat's unreadable limits gets its cause, other pauses and the alerts are kept", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const path = built(scratch, files().slice(0, 18));
      const old = new DatabaseSync(path);
      old.exec(`INSERT INTO provider_pauses (id, provider, kind, reason, started_at, ended_at) VALUES
          ('pau_limits', 'boat', 'refused', 'Boat limits could not be checked', 1, NULL),
          ('pau_refused', 'pool', 'refused', 'Boat refused provisioning', 1, NULL),
          ('pau_old', 'boat', 'refused', 'Boat limits could not be checked', 1, 2),
          ('pau_admin', 'boat', 'admin', 'Boat limits could not be checked', 1, NULL);
        INSERT INTO alerts (kind, summary, seen_at, mailed_at) VALUES ('disputes', '3 disputes', 5, 6);`);
      old.close();
      const db = new Db(path);
      try {
        assert.deepEqual(db.all<object>("SELECT id, cause FROM provider_pauses ORDER BY id").map((r) => ({ ...r })), [
          { id: "pau_admin", cause: null }, { id: "pau_limits", cause: "limits_unreadable" }, { id: "pau_old", cause: null }, { id: "pau_refused", cause: null },
        ], "only the automatic one still open for unreadable limits ends by itself");
        assert.deepEqual(db.all<object>("SELECT kind, summary, seen_at, mailed_at FROM alerts").map((r) => ({ ...r })), [{ kind: "disputes", summary: "3 disputes", seen_at: 5, mailed_at: 6 }]);
        db.run("INSERT INTO alerts (kind, summary, seen_at) VALUES ('provider_scope', 'boat', 7)");
        db.run("INSERT INTO alerts (kind, summary, seen_at) VALUES ('refund_failed', 'sbx', 8)");
        db.run("INSERT INTO provider_pauses (id, provider, kind, reason, started_at) VALUES ('pau_run', 'boat', 'failures', 'a run of failures', 9)");
        assert.deepEqual(db.all("PRAGMA foreign_key_check"), []);
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("a database that took main_handover_wake before session_holder, at 18, adds only the new migrations", () => {
    const scratch = mkdtempSync(join(tmpdir(), "kuvo-account-migrate-"));
    try {
      const oldOrder = [...files().slice(0, 14), named("main_handover_wake"), named("session_holder"), named("licence_renewals"), named("licence_reactivation")];
      const path = built(scratch, oldOrder);
      const before = new DatabaseSync(":memory:");
      for (const file of oldOrder) before.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      // Apply only the migrations after the release that had the alternate order.
      for (const file of files().slice(oldOrder.length)) before.exec(readFileSync(join(ACCOUNT_DIR, "migrations", file), "utf8"));
      const schemaBefore = before.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").all().map((r) => ({ ...r }));
      before.close();

      const db = new Db(path);
      try {
        assert.equal(db.get<{ user_version: number }>("PRAGMA user_version")?.user_version, MIGRATIONS);
        assert.deepEqual(schema(db), schemaBefore);
        assert.equal(db.get<{ email: string }>("SELECT email FROM accounts")?.email, "owner@example.com");
      } finally {
        db.close();
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
