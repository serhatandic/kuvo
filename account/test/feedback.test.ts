// Real HTTP and SQLite with the account test clock and a mail catcher.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { call, clock, db, freshIp, freshKey, mail, minuteJob, MINUTE, useService } from "./http.ts";

const to = "inbox@example.test";
const message = "0123456789";
const install = "1".repeat(32);
function send(body: unknown = { message }, key = freshKey(), id = install, ip = freshIp()) {
  return call("POST", "/v1/feedback", { ip, body, headers: { "idempotency-key": key, "kuvo-feedback-install": id } });
}
const pending = () => db().all("SELECT * FROM feedback");

describe("private feedback", () => {
  useService({ MAILER: "resend", RESEND_API_KEY: "test", FEEDBACK_TO: to });
  it("accepts a message alone, deletes it on acceptance and suppresses duplicate delivery", async () => {
    const key = freshKey();
    assert.equal((await send({ message }, key)).status, 202);
    assert.deepEqual(pending(), []);
    assert.equal((await send({ message }, key)).status, 202);
    assert.equal(mail.sent.length, 1);
    assert.equal(mail.sent[0]?.to, to);
    assert.equal(mail.sent[0]?.text, message);
    assert.equal(mail.sent[0]?.replyTo, undefined);
  });

  it("uses the given reply address and only the selected details", async () => {
    const replyEmail = "sam+kuvo@example.test";
    const body = { message: "🙂".repeat(5000), replyEmail, environment: { version: "0.8.0-beta.12", os: "macOS" } };
    assert.equal((await send(body)).status, 202);
    assert.equal(mail.sent[0]?.replyTo, replyEmail);
    assert.equal(mail.sent[0]?.to, to);
    for (const value of [body.message, body.environment.version, body.environment.os]) assert.ok(mail.sent[0]?.text.includes(value));
    assert.deepEqual(pending(), []);
  });

  it("rejects bad lengths, addresses, metadata and extra fields without mailing", async () => {
    for (const body of [{}, { message: 5 }, { message: " 123456789 " }, { message: "🙂".repeat(5001) },
      { message, logs: "private" }, { message, environment: { os: "macOS", version: "dev", path: "/" } },
      { message, environment: { os: "other", version: "dev" } }, { message, environment: null },
      ...[null, "", "bad@", "a@example", "a@b.co,c@d.co", "a@b.co\r\nCc:x@y.com", ".a@b.co", "a@.b.co", 5].map(replyEmail => ({ message, replyEmail }))]) {
      assert.equal((await send(body)).status, 400);
    }
    assert.equal((await send({ message }, freshKey(), "")).status, 400);
    assert.equal((await send({ message }, "bad")).status, 400);
    assert.deepEqual(mail.sent, []);
    assert.deepEqual(pending(), []);
  });

  for (const by of ["install", "ip"]) it("limits by " + by, async () => {
    const ip = freshIp();
    const request = (i: number) => send({ message }, freshKey(), by === "install" ? install : i.toString(16).padStart(32, "0"), by === "ip" ? ip : freshIp());
    const limit = by === "install" ? 5 : 20;
    for (let i = 0; i < limit; i++) assert.equal((await request(i)).status, 202);
    const refused = await request(limit);
    assert.equal(refused.status, 429);
    assert.ok(Number(refused.headers.get("retry-after")) > 0);
    assert.equal(mail.sent.length, limit);
    clock.advance(15 * MINUTE);
    assert.equal((await request(limit + 1)).status, 202);
  });

  it("keeps failed mail until a retry succeeds", async () => {
    mail.failing = true;
    const key = freshKey();
    assert.equal((await send({ message }, key)).status, 202);
    assert.equal((await send({ message }, key)).status, 202);
    assert.equal(pending().length, 1);
    mail.failing = false;
    await minuteJob();
    assert.equal(mail.sent.length, 0);
    clock.advance(MINUTE);
    await minuteJob();
    assert.equal(mail.sent.length, 1);
    assert.deepEqual(pending(), []);
  });

  it("backs off and deletes after the final failure with a single private log", async (t) => {
    const log = t.mock.method(console, "error", () => {});
    mail.failing = true;
    const key = freshKey();
    assert.equal((await send({ message }, key)).status, 202);
    for (const minutes of [1, 5, 30, 120]) {
      clock.advance(minutes * MINUTE - 1);
      await minuteJob();
      assert.equal(pending().length, 1);
      clock.advance(1);
      await minuteJob();
    }
    assert.deepEqual(pending(), []);
    assert.equal(log.mock.calls.length, 1);
    assert.equal(JSON.stringify(log.mock.calls[0]?.arguments).includes(message), false);
    // A sender that missed the first acknowledgement can explicitly try again.
    mail.failing = false;
    assert.equal((await send({ message }, key)).status, 202);
    assert.equal(mail.sent.length, 1);
  });
});

describe("feedback without an inbox", () => {
  useService();
  it("leaves the draft with the sender", async () => {
    assert.equal((await send()).status, 503);
    assert.deepEqual(pending(), []);
    assert.deepEqual(mail.sent, []);
  });
});

it("passes the optional reply address and retry key to the mail provider", async (t) => {
  const { ResendMailer } = await import("../src/mail.ts");
  const transport = t.mock.method(globalThis, "fetch", async () => new Response("{}", { status: 200 }));
  const sender = new ResendMailer("test", "sender@example.test");
  const replyTo = "reader@example.test";
  await sender.send({ to, subject: "test", text: message, replyTo, idempotencyKey: install });
  const options = transport.mock.calls[0]!.arguments[1] as RequestInit;
  assert.equal(new Headers(options.headers).get("idempotency-key"), install);
  const body = JSON.parse(String(options.body));
  assert.deepEqual(body.to, [to]);
  assert.equal(body.reply_to, replyTo);
});
