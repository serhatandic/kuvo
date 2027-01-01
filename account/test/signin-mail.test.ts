// Both sign-in routes and mail clients, with the two providers on loopback.
import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it, type TestContext } from "node:test";
import { checkMail } from "../src/check-mail.ts";
import { parseConfig } from "../src/config.ts";
import { ResendMailer } from "../src/mail.ts";
import { post } from "../src/outbox.ts";
import { SesMailer } from "../src/ses.ts";
import { FakeResend } from "./fake-resend.ts";
import { FakeSes, sesSettings } from "./fake-ses.ts";
import { ADMIN_EMAIL, call, clock, db, deps, freshKey, sendPost, startSignIn, testEnv, useService, verify } from "./http.ts";

const settings = { ...sesSettings, RESEND_API_KEY: "private-test-key", SIGNIN_BACKUP_MAILER: "resend",
  OWNER_EMAIL: ADMIN_EMAIL, TURNSTILE_SITE_KEY: "site", TURNSTILE_SECRET: "test" };
const to = "reader@example.test";
const denied = (resource: string) => ({
  status: 403, type: "AccessDeniedException:private",
  body: { message: `User EXAMPLE cannot send on resource arn:aws:ses:eu-north-1:123456789012:${resource}/private.example for ${to}` },
});

function capture(t: TestContext) {
  let done: () => void;
  const logged = new Promise<void>(resolve => { done = resolve; });
  const lines: string[] = [];
  t.mock.method(console, "error", (...args: unknown[]) => {
    lines.push(args.join(" "));
    done();
  });
  return { lines, logged };
}

const web = (fields: Record<string, string>) => call("POST", "/v1/signin/web", {
  headers: { origin: "http://localhost:8791", "content-type": "application/x-www-form-urlencoded" },
  rawBody: new URLSearchParams(fields).toString(),
});

describe("the sign-in backup", () => {
  useService(settings);
  let ses: FakeSes, resend: FakeResend;
  beforeEach(async () => {
    ses = new FakeSes();
    resend = new FakeResend(clock);
    await ses.start();
    await resend.start();
    const { config } = deps();
    deps().mailer = new SesMailer(config.ses!, config.mailFrom, ses.origin);
    deps().signinBackup = new ResendMailer(settings.RESEND_API_KEY, config.mailFrom, resend.endpoint);
  });
  afterEach(async () => { await ses.stop(); await resend.stop(); });

  it("a 403 sends the same working code through Resend in the original request", async t => {
    const { lines } = capture(t);
    ses.next = denied("configuration-set");
    const key = freshKey();
    const started = await startSignIn(to, { key });
    assert.equal(started.status, 202);
    assert.deepEqual((await startSignIn(to, { key })).json, started.json);
    assert.equal(ses.asked.length, 1);
    assert.equal(resend.asked.length, 1);
    const sent = resend.inbox[0]!;
    const first = ses.asked[0]!.Content.Simple;
    assert.deepEqual([sent.to, sent.subject, sent.text, sent.html], [to, first.Subject.Data, first.Body.Text.Data, first.Body.Html!.Data]);
    assert.equal((await verify(started.json.challengeId, sent.subject.split(" ")[0]!)).status, 200);
    assert.deepEqual(lines, ["sign-in mail sent by backup resend after ses HTTP 403 AccessDeniedException (configuration set)"]);
  });

  it("a lost answer goes straight to the backup without a second try at SES", async t => {
    const { lines } = capture(t);
    ses.next = "answer-lost";
    assert.equal((await startSignIn(to)).status, 202);
    assert.deepEqual(ses.inbox, [to]);
    assert.equal(resend.inbox[0]?.text, ses.asked[0]?.Content.Simple.Body.Text.Data);
    assert.deepEqual(lines, ["sign-in mail sent by backup resend after ses no response (network error)"]);
  });

  it("an SES response without a message ID still needs the backup", async t => {
    const { lines } = capture(t);
    ses.next = "missing-id";
    assert.equal((await startSignIn(to)).status, 202);
    assert.equal(ses.asked.length, 1);
    assert.equal(resend.inbox.length, 1);
    assert.deepEqual(lines, ["sign-in mail sent by backup resend after ses HTTP 200 MissingMessageId"]);
  });

  it("a silent SES leaves time for Resend inside the 15 second request", { timeout: 12_000 }, async t => {
    const { lines } = capture(t);
    ses.next = "silent";
    const started = await startSignIn(to);
    assert.equal(started.status, 202);
    assert.equal(ses.asked.length, 1);
    assert.equal(resend.inbox[0]?.text, ses.asked[0]!.Content.Simple.Body.Text.Data);
    assert.deepEqual(lines, ["sign-in mail sent by backup resend after ses no response (timeout)"]);
  });

  it("neither a bad address nor rejected content goes to another provider", async t => {
    const { lines } = capture(t);
    for (const message of ["Invalid recipient address", "Invalid message content"]) {
      ses.next = { status: 400, body: { __type: "com.amazonaws.ses#MessageRejected", message } };
      assert.equal((await startSignIn(to)).json.error, "mail_unavailable");
    }
    assert.equal(resend.asked.length, 0);
    assert.deepEqual(lines, Array(2).fill("sign-in mail failed: ses HTTP 400 MessageRejected"));
  });

  it("both refusals are logged without private fields and the same request can start afresh", async t => {
    const { lines } = capture(t);
    const key = freshKey();
    ses.next = denied("identity");
    resend.outcome = () => ({ status: 429, name: "daily_quota_exceeded", message: `${to} private-test-key 123456789012` });
    const failed = await startSignIn(to, { key });
    assert.equal(failed.status, 503);
    assert.deepEqual(failed.json, { error: "mail_unavailable" });
    assert.deepEqual(lines, ["sign-in mail failed: ses HTTP 403 AccessDeniedException (identity), resend HTTP 429 daily_quota_exceeded"]);
    assert.equal(db().get("SELECT 1 FROM signin_challenges"), undefined);
    assert.equal((await startSignIn(to, { key })).status, 202);
    assert.deepEqual(ses.inbox, [to]);
    assert.equal(resend.asked.length, 1);
  });

  it("the web code also signs in after a refusal, without exposing the provider in the page", { timeout: 5000 }, async t => {
    const { lines, logged } = capture(t);
    ses.next = denied("identity");
    const started = await web({ email: ADMIN_EMAIL, "cf-turnstile-response": "human" });
    assert.doesNotMatch(started.text, /AccessDenied|resend|Amazon SES/);
    await logged;
    assert.deepEqual(lines, ["sign-in mail sent by backup resend after ses HTTP 403 AccessDeniedException (identity)"]);
    const challenge = started.text.match(/name="challenge" value="([^"]+)"/)![1]!;
    const code = resend.inbox[0]!.subject.split(" ")[0]!;
    assert.equal((await web({ challenge, code })).status, 303);
  });

  it("even a web failure logs both statuses and never echoes unrecognized provider text", { timeout: 5000 }, async t => {
    const { lines, logged } = capture(t);
    ses.next = { status: 503, body: { code: "EXAMPLE", message: ADMIN_EMAIL } };
    resend.outcome = () => ({ status: 403, name: "private-test-key", message: ses.asked[0]!.Content.Simple.Subject.Data });
    const started = await web({ email: ADMIN_EMAIL, "cf-turnstile-response": "human" });
    assert.equal(started.status, 200);
    assert.match(started.text, /name="challenge"/);
    await logged;
    assert.deepEqual(lines, ["sign-in mail failed: ses HTTP 503 unknown, resend HTTP 403 unknown"]);
    assert.equal(db().get("SELECT 1 FROM signin_challenges"), undefined);
  });

  it("a notice waits for SES and never uses the sign-in backup", async () => {
    ses.next = denied("identity");
    post(deps(), freshKey(), { to, subject: "An account notice", text: "Notice" });
    await sendPost();
    assert.equal(ses.asked.length, 1);
    assert.ok(db().get("SELECT 1 FROM outbox"));
    assert.equal(resend.asked.length, 0);
  });
});

describe("when Resend is the main sender", () => {
  useService({ ...settings, MAILER: "resend", SIGNIN_BACKUP_MAILER: "ses" });

  it("a bad recipient stops there, but an access error passes the code to SES", async t => {
    const { lines } = capture(t);
    const resend = new FakeResend(clock);
    await resend.start();
    t.after(() => resend.stop());
    const ses = new FakeSes();
    await ses.start();
    t.after(() => ses.stop());
    const { config } = deps();
    deps().mailer = new ResendMailer(config.resendApiKey!, config.mailFrom, resend.endpoint);
    deps().signinBackup = new SesMailer(config.ses!, config.mailFrom, ses.origin);
    resend.outcome = () => ({ status: 422, name: "validation_error", message: to });
    assert.equal((await startSignIn(to)).json.error, "mail_unavailable");
    assert.equal(ses.asked.length, 0);
    resend.outcome = () => ({ status: 403, name: "invalid_api_key", message: settings.RESEND_API_KEY });
    assert.equal((await startSignIn(to)).status, 202);
    assert.deepEqual(ses.inbox, [to]);
    assert.deepEqual(lines, ["sign-in mail failed: resend HTTP 422 validation_error",
      "sign-in mail sent by backup ses after resend HTTP 403 invalid_api_key"]);
  });
});

describe("without a backup", () => {
  useService({ ...sesSettings, RESEND_API_KEY: "unused" });

  it("a key alone enables nothing, and only an unclear result retries the main sender", async t => {
    const { lines } = capture(t);
    const ses = new FakeSes();
    await ses.start();
    t.after(() => ses.stop());
    deps().mailer = new SesMailer(deps().config.ses!, deps().config.mailFrom, ses.origin);
    ses.next = denied("identity");
    assert.equal((await startSignIn(to)).json.error, "mail_unavailable");
    assert.equal(ses.asked.length, 1);
    ses.next = "answer-lost";
    assert.equal((await startSignIn(to)).status, 202);
    assert.equal(ses.asked.length, 3);
    assert.deepEqual(ses.asked[1], ses.asked[2]);
    assert.deepEqual(lines, ["sign-in mail failed: ses HTTP 403 AccessDeniedException (identity)",
      "sign-in mail sent on retry after ses no response (network error)"]);
  });
});

it("only an explicit, different and fully configured sender can be the sign-in backup", () => {
  const read = (env: Record<string, string>) => parseConfig(testEnv({ ...settings, ...env }));
  assert.equal(read({ SIGNIN_BACKUP_MAILER: "" }).signinBackupMailer, null);
  assert.equal(read({}).signinBackupMailer, "resend");
  assert.equal(read({ MAILER: "resend", SIGNIN_BACKUP_MAILER: "ses" }).ses?.region, sesSettings.SES_REGION);
  assert.throws(() => read({ SIGNIN_BACKUP_MAILER: "ses" }), /SIGNIN_BACKUP_MAILER.*different.*MAILER/);
  assert.throws(() => read({ SIGNIN_BACKUP_MAILER: "console" }), /SIGNIN_BACKUP_MAILER/);
  assert.throws(() => read({ SIGNIN_BACKUP_MAILER: "automatic" }), /SIGNIN_BACKUP_MAILER/);
  assert.throws(() => read({ RESEND_API_KEY: "" }), /RESEND_API_KEY is missing/);
  for (const name of ["SES_REGION", "SES_ACCESS_KEY_ID", "SES_SECRET_ACCESS_KEY"]) {
    assert.throws(() => read({ MAILER: "resend", SIGNIN_BACKUP_MAILER: "ses", [name]: "" }), new RegExp(name));
  }
});

it("the check makes one request to the chosen provider even when the main sender fails", async t => {
  const env = testEnv(settings);
  const { lines } = capture(t);
  const log = t.mock.method(console, "log", () => {});
  const requests: string[] = [];
  t.mock.method(globalThis, "fetch", async (url: URL | string, init: RequestInit) => {
    requests.push(String(url));
    const mail = JSON.parse(String(init.body));
    if (mail.Destination) {
      assert.deepEqual(mail.Destination.ToAddresses, [to]);
      return Response.json({ Code: "AccessDenied", Message: denied("configuration-set").body.message }, { status: 403 });
    }
    assert.deepEqual(mail.to, [to]);
    return Response.json({ id: "private-id" });
  });
  assert.equal(await checkMail(env, ["main", to]), false);
  assert.deepEqual(lines, ["ses HTTP 403 AccessDenied (configuration set)"]);
  assert.equal(await checkMail(env, ["backup", to]), true);
  assert.deepEqual(log.mock.calls.map(c => c.arguments), [["resend accepted"]]);
  assert.equal(await checkMail(testEnv(sesSettings), ["backup", to]), false);
  assert.equal(await checkMail(testEnv(), ["main", to]), false);
  assert.equal(await checkMail(env, ["main", to + ",another@example.test"]), false);
  assert.equal(await checkMail(env, ["other", to]), false);
  assert.doesNotMatch(lines.join(" "), /@|EXAMPLE|private|123456789012/);
  assert.deepEqual(requests, ["https://email.eu-north-1.amazonaws.com/v2/email/outbound-emails", "https://api.resend.com/emails"]);
});
