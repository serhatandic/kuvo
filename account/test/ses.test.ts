// Real sign-in, feedback, outbox and SES client. The provider is a loopback server, or a
// captured fetch for the production URL. The signing example uses AWS's public test credentials.
import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it } from "node:test";
import { ConfigError, parseConfig } from "../src/config.ts";
import { mailerFor, releaseOutMail } from "../src/mail.ts";
import { post } from "../src/outbox.ts";
import { SesMailer, signedPost } from "../src/ses.ts";
import { FakeSes, sesSettings } from "./fake-ses.ts";
import { call, clock, db, deps, freshKey, MINUTE, restart, sendPost, startSignIn, testEnv, useService, verify } from "./http.ts";

const to = "reader@example.test";
const feedback = "feedback@example.test";
const settings = { ...sesSettings, FEEDBACK_TO: feedback };

it("signs the AWS SigV4 post-x-www-form-urlencoded test vector", () => {
  // https://github.com/boto/botocore/tree/develop/tests/unit/auth/aws4_testsuite/post-x-www-form-urlencoded
  const example = { region: "us-east-1", accessKeyId: "AKIDEXAMPLE", secretAccessKey: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY" };
  const signed = signedPost(example, new URL("https://example.amazonaws.com/"), "service",
    "application/x-www-form-urlencoded", "Param1=value1", new Date("2015-08-30T12:36:00Z"));
  assert.equal(signed.authorization, "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, " +
    "SignedHeaders=content-type;host;x-amz-date, Signature=ff11897932ad3f4e8b18135d722051e5ac45fc38421b1da7b9d196a0fe09473a");
});

it("requires the selected sender's settings only, and never puts their values in a startup error", () => {
  for (const name of ["SES_REGION", "SES_ACCESS_KEY_ID", "SES_SECRET_ACCESS_KEY", "MAIL_FROM"]) {
    assert.throws(() => parseConfig(testEnv({ ...settings, [name]: "" })), new RegExp(name));
  }
  assert.throws(() => parseConfig(testEnv({ ...settings, SES_REGION: "bad.region", SES_SECRET_ACCESS_KEY: "secret value" })),
    error => error instanceof ConfigError && /SES_REGION.*SES_SECRET_ACCESS_KEY/.test(error.message) && !error.message.includes("secret value"));
  assert.throws(() => parseConfig(testEnv({ ...settings, SES_ACCESS_KEY_ID: "EXAMPLE…" })), /SES_ACCESS_KEY_ID/);
  assert.throws(() => parseConfig(testEnv({ FEEDBACK_TO: feedback })), /FEEDBACK_TO/);
  const both = { ...settings, RESEND_API_KEY: "test" };
  assert.equal(mailerFor(parseConfig(testEnv(both))).keyLifetimeMs, 0);
  assert.equal(mailerFor(parseConfig(testEnv({ ...both, MAILER: "resend" }))).keyLifetimeMs, 86_400_000);
});

it("the local console prints the recipient, subject and text", async t => {
  const log = t.mock.method(console, "log", () => {});
  await mailerFor(parseConfig(testEnv())).send({ to, subject: "Sensitive", text: "Private text", idempotencyKey: "secret" });
  assert.deepEqual(log.mock.calls.map(c => c.arguments), [[`[mail] to ${to}: Sensitive\nPrivate text`]]);
});

it("posts the same release email with both unsubscribe headers to the configured region", async t => {
  const config = parseConfig(testEnv({ ...settings, SES_REGION: "eu-west-1" }));
  const transport = t.mock.method(globalThis, "fetch", async () => Response.json({ MessageId: "accepted" }));
  const mail = releaseOutMail(to, "linux", { website: config.websiteUrl, unsubscribe: "https://example.test/unsubscribe" });
  await mailerFor(config).send({ ...mail, idempotencyKey: "internal-only" });
  const [url, init] = transport.mock.calls[0]!.arguments as [URL, RequestInit];
  assert.equal(String(url), "https://email.eu-west-1.amazonaws.com/v2/email/outbound-emails");
  assert.equal(init.method, "POST");
  assert.equal(init.redirect, "error");
  const headers = new Headers(init.headers);
  assert.equal(headers.has("idempotency-key"), false);
  assert.equal(headers.get("content-type"), "application/json");
  assert.match(headers.get("authorization")!, /^AWS4-HMAC-SHA256 Credential=EXAMPLE\/\d{8}\/eu-west-1\/ses\/aws4_request,/);
  assert.match(headers.get("x-amz-date")!, /^\d{8}T\d{6}Z$/);
  assert.deepEqual(JSON.parse(String(init.body)), {
    FromEmailAddress: "Kuvo <no-reply@mail.kuvo.run>", Destination: { ToAddresses: [to] },
    Content: { Simple: {
      Subject: { Charset: "UTF-8", Data: mail.subject },
      Body: { Text: { Charset: "UTF-8", Data: mail.text }, Html: { Charset: "UTF-8", Data: mail.html } },
      Headers: [{ Name: "List-Unsubscribe", Value: "<https://example.test/unsubscribe>" },
        { Name: "List-Unsubscribe-Post", Value: "List-Unsubscribe=One-Click" }],
    } },
  });
});

describe("mail through Amazon SES", () => {
  useService(settings);
  let ses: FakeSes;
  beforeEach(async () => {
    ses = new FakeSes();
    await ses.start();
    deps().mailer = new SesMailer(deps().config.ses!, deps().config.mailFrom, ses.origin);
  });
  afterEach(() => ses.stop());

  it("an unclear answer for a sign-in retries the same usable code", async () => {
    ses.next = "answer-lost";
    const started = await startSignIn(to);
    assert.equal(started.status, 202);
    assert.deepEqual(ses.inbox, [to, to]);
    assert.deepEqual(ses.asked[0], ses.asked[1]);
    const code = ses.asked[0]!.Content.Simple.Subject.Data.split(" ")[0]!;
    assert.equal((await verify(started.json.challengeId, code)).status, 200);
  });

  it("passes private feedback as text only, with the reader's reply address", async () => {
    const message = "A short note about Kuvo 🙂";
    const sent = await call("POST", "/v1/feedback", { body: { message, replyEmail: to },
      headers: { "idempotency-key": freshKey(), "kuvo-feedback-install": "a".repeat(32) } });
    assert.equal(sent.status, 202);
    assert.deepEqual(ses.inbox, [feedback]);
    assert.deepEqual(ses.asked[0]!.ReplyToAddresses, [to]);
    assert.deepEqual(ses.asked[0]!.Content.Simple.Body, { Text: { Charset: "UTF-8", Data: message } });
  });

  const notice = { to, subject: "Notice", text: "Private text" };
  const waiting = () => db().all("SELECT id FROM outbox").length;
  it("a MessageRejected header alone cannot distinguish an unverified sender from invalid content", async () => {
    for (const body of [undefined, { message: "Unknown problem" }]) {
      ses.next = { status: 400, type: "MessageRejected", body };
      post(deps(), freshKey(), notice);
      await sendPost();
      assert.equal(waiting(), 1);
      clock.advance(MINUTE);
      await sendPost();
    }
    assert.deepEqual(ses.inbox, [to, to]);
  });

  it("only a definite refusal of the message drops a notice, even on 400 or 403", async t => {
    const log = t.mock.method(console, "error", () => {});
    for (const [status, type] of [
      [400, "AccountSuspendedException"], [400, "BadRequestException"], [400, "LimitExceededException"],
      [400, "MailFromDomainNotVerifiedException"], [404, "NotFoundException"], [400, "SendingPausedException"],
      [429, "TooManyRequestsException"], [400, "TooManyRequests"], [400, "ThrottlingException"],
      [403, "SignatureDoesNotMatch"], [403, "InvalidClientTokenId"], [400, "RequestTimeTooSkewed"],
      [403, "AccessDeniedException"], [400, "UnrecognizedClientException"], [400, "MessageRejected"],
      [400, "FutureError"], [400, undefined], [408, "RequestTimeoutException"], [503, "ServiceUnavailable"],
    ] as const) {
      const message = "Email address is not verified. " + to + " Private text EXAMPLE";
      ses.next = { status, type, body: { message } };
      post(deps(), freshKey(), notice);
      await sendPost();
      assert.equal(waiting(), 1, type);
      clock.advance(MINUTE);
      await sendPost();
      assert.equal(waiting(), 0, type);
    }
    ses.next = { status: 400, body: { __type: "com.amazonaws.ses#MessageRejected", message: "Invalid content" } };
    const arrived = ses.inbox.length;
    post(deps(), freshKey(), notice);
    await sendPost();
    assert.equal(waiting(), 0);
    assert.equal(ses.inbox.length, arrived);
    ses.next = { status: 403, type: "SignatureDoesNotMatch", body: { message: "Private text EXAMPLE " + to } };
    assert.equal((await startSignIn(to)).json.error, "mail_unavailable");
    assert.doesNotMatch(JSON.stringify(log.mock.calls.map(c => c.arguments)), /reader@|Private text|EXAMPLE/);
  });

  it("a notice with a lost answer remains queued across a restart", async () => {
    ses.next = "answer-lost";
    post(deps(), freshKey(), notice);
    await sendPost();
    assert.equal(waiting(), 1);
    await restart();
    clock.advance(MINUTE);
    await sendPost();
    assert.equal(waiting(), 0);
    assert.deepEqual(ses.inbox, [to, to]);
  });
});
