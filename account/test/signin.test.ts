import assert from "node:assert/strict";
import type { Mail } from "../src/mail.ts";
import { describe, it } from "node:test";
import { call, clock, db, freshKey, mail, MINUTE, signIn, startSignIn, useService, verify } from "./http.ts";

useService();

const count = (table: string) => db().get<{ n: number }>(`SELECT COUNT(*) AS n FROM ${table}`)!.n;

describe("signing in by email code", () => {
  it("sign-in happy path: a code by mail, typed loosely, gives a session and makes the account", async () => {
    const started = await startSignIn("Ada@Example.com ");
    assert.equal(started.status, 202);
    assert.equal(started.json.challengeId.startsWith("chl_"), true);
    assert.deepEqual(started.json, {
      challengeId: started.json.challengeId,
      expiresAt: new Date(clock.now() + 10 * MINUTE).toISOString(),
      resendAt: new Date(clock.now() + MINUTE).toISOString(),
    });
    const code = mail.codeFor("ada@example.com");
    assert.match(code, /^[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{8}$/);
    assert.equal(count("accounts"), 0);

    const typed = `${code.slice(0, 4).toLowerCase()} - ${code.slice(4)}`;
    const verified = await verify(started.json.challengeId, typed);
    assert.equal(verified.status, 200);
    assert.equal(verified.json.account.email, "ada@example.com");
    assert.equal(verified.json.account.created, true);

    const me = await call("GET", "/v1/me", { token: verified.json.token });
    assert.deepEqual(me.json.account, { id: verified.json.account.id, email: "ada@example.com" });

    // One use only.
    assert.equal((await verify(started.json.challengeId, code)).json.error, "code_used");

    // Nothing readable is stored: no code, no token.
    const challenge = db().get<{ code_hmac: string }>("SELECT code_hmac FROM signin_challenges")!;
    assert.equal(challenge.code_hmac.includes(code), false);
    const session = db().get<{ token_hash: string }>("SELECT token_hash FROM sessions")!;
    assert.notEqual(session.token_hash, verified.json.token);

    // Signing in again finds the same account.
    clock.advance(2 * MINUTE);
    const again = await startSignIn("ada@example.com");
    const second = await verify(again.json.challengeId, mail.codeFor("ada@example.com"));
    assert.deepEqual(second.json.account, { id: verified.json.account.id, email: "ada@example.com", created: false });
  });

  it("the wrong code five times ends the code, even for the right one after", async () => {
    const started = await startSignIn("bea@example.com");
    const code = mail.codeFor("bea@example.com");
    for (let left = 4; left >= 0; left--) {
      const wrong = await verify(started.json.challengeId, "ZZZZZZZZ");
      assert.equal(wrong.status, 400);
      assert.deepEqual(wrong.json, { error: "wrong_code", attemptsLeft: left });
    }
    const right = await verify(started.json.challengeId, code);
    assert.equal(right.status, 429);
    assert.equal(right.json.error, "too_many_attempts");
    assert.equal(count("accounts"), 0);
  });

  it("an expired code is refused after ten minutes", async () => {
    const started = await startSignIn("cy@example.com");
    clock.advance(10 * MINUTE);
    const late = await verify(started.json.challengeId, mail.codeFor("cy@example.com"));
    assert.equal(late.json.error, "code_expired");
    assert.equal(count("accounts"), 0);
  });

  it("resending waits 60 seconds on the same network and leaves each challenge usable once", async () => {
    const first = await startSignIn("dee@example.com");
    const firstCode = mail.codeFor("dee@example.com");
    clock.advance(59_000);
    const early = await startSignIn("dee@example.com");
    assert.equal(early.status, 429);
    assert.equal(early.json.error, "code_recently_sent");
    assert.equal(early.headers.get("retry-after"), "1");
    assert.equal(mail.to("dee@example.com").length, 1);

    clock.advance(1_000);
    const second = await startSignIn("dee@example.com");
    assert.equal(second.status, 202);
    assert.equal(mail.to("dee@example.com").length, 2);
    assert.equal((await verify(first.json.challengeId, firstCode)).status, 200);
    assert.equal((await verify(second.json.challengeId, mail.codeFor("dee@example.com"))).status, 200);
  });

  it("the same answer for unknown and known emails", async () => {
    await signIn("known@example.com");
    clock.advance(2 * MINUTE);
    const known = await startSignIn("known@example.com");
    const unknown = await startSignIn("unknown@example.com");
    assert.equal(known.status, unknown.status);
    assert.deepEqual(Object.keys(known.json).sort(), Object.keys(unknown.json).sort());
    assert.equal(known.json.expiresAt, unknown.json.expiresAt);
    assert.equal(known.json.resendAt, unknown.json.resendAt);
    assert.equal(mail.to("known@example.com").length, 2);
    assert.equal(mail.to("unknown@example.com").length, 1);
  });

  it("a retried start with the same idempotency key sends one mail and gives the same answer", async () => {
    const key = freshKey();
    const first = await startSignIn("eve@example.com", { key });
    const retry = await startSignIn("eve@example.com", { key });
    assert.equal(retry.status, 202);
    assert.deepEqual(retry.json, first.json);
    assert.equal(mail.to("eve@example.com").length, 1);
    assert.equal((await startSignIn("other@example.com", { key })).json.error, "idempotency_key_reused");
    assert.equal((await call("POST", "/v1/signin/start", { body: { email: "eve@example.com" } })).json.error, "missing_idempotency_key");
  });

  it("a lost mail answer retries the same code and the same provider key", async t => {
    const address = "lost@example.com";
    const deliver = mail.send.bind(mail);
    t.mock.method(mail, "send", async (message: Mail) => {
      await deliver(message);
      if (mail.sent.length === 1) throw new Error("answer lost");
    });
    const started = await startSignIn(address);
    assert.equal(started.status, 202);
    assert.equal(mail.sent.length, 2);
    assert.ok(mail.sent[0]!.idempotencyKey);
    assert.deepEqual(mail.sent[0], mail.sent[1]);
    assert.equal((await verify(started.json.challengeId, mail.codeFor(address))).status, 200);
  });

  it("a code that couldn't be mailed is forgotten, so trying again sends one at once", async () => {
    const key = freshKey();
    mail.failing = true;
    assert.equal((await startSignIn("fay@example.com", { key })).json.error, "mail_unavailable");
    mail.failing = false;
    const retry = await startSignIn("fay@example.com", { key });
    assert.equal(retry.status, 202);
    assert.equal((await verify(retry.json.challengeId, mail.codeFor("fay@example.com"))).status, 200);
  });

  it("parallel checks of one code make one session", async () => {
    const started = await startSignIn("gil@example.com");
    const code = mail.codeFor("gil@example.com");
    const answers = await Promise.all(Array.from({ length: 6 }, () => verify(started.json.challengeId, code)));
    assert.equal(answers.filter((a) => a.status === 200).length, 1);
    assert.equal(count("sessions"), 1);
  });
});

describe("rate limits", () => {
  it("5 ordinary starts per email every 15 minutes, then only a fresh network can send", async () => {
    for (let i = 0; i < 5; i++) {
      assert.equal((await startSignIn("gus@example.com", { ip: `192.0.2.${i + 1}` })).status, 202);
      clock.advance(MINUTE);
    }
    const sixth = await startSignIn("gus@example.com", { ip: "192.0.2.1" });
    assert.equal(sixth.status, 429);
    assert.equal(sixth.json.error, "rate_limited");
    assert.ok(Number(sixth.headers.get("retry-after")) > 0);
    assert.equal((await startSignIn("gus@example.com", { ip: "192.0.2.99" })).status, 202);
    clock.advance(15 * MINUTE);
    assert.equal((await startSignIn("gus@example.com", { ip: "192.0.2.1" })).status, 202);
  });

  it("another network can start at once and exhausting its own tries leaves the first code working", async () => {
    const email = "first@example.com";
    const first = await startSignIn(email);
    const saved = mail.codeFor(email);
    const other = await startSignIn(email, { ip: "2001:db8::1" });
    assert.equal(other.status, 202);
    for (let i = 0; i < 5; i++) assert.equal((await verify(other.json.challengeId, "00000000")).json.attemptsLeft, 4 - i);
    assert.equal((await verify(other.json.challengeId, mail.codeFor(email))).json.error, "too_many_attempts");
    clock.advance(10 * MINUTE - 1);
    assert.equal((await verify(first.json.challengeId, saved)).status, 200);
  });

  it("after ten sends, one stays available to a new /48, up to 30 in a rolling day", async () => {
    const email = "hoa@example.com";
    const start = (ip: string) => startSignIn(email, { ip });
    for (let i = 0; i < 10; i++) {
      assert.equal((await start("192.0.2.1")).status, 202);
      clock.advance(4 * MINUTE);
    }
    assert.equal((await start("192.0.2.1")).status, 429);
    const own = await start("2001:db8:1:1::1");
    assert.equal(own.status, 202);
    const code = mail.codeFor(email);
    clock.advance(MINUTE);
    assert.equal((await start("2001:db8:1:2::2")).status, 429);
    assert.equal((await verify(own.json.challengeId, code)).status, 200);
    for (let i = 2; i <= 20; i++) assert.equal((await start(`2001:db8:${i}::1`)).status, 202);
    clock.advance(16 * 60 * MINUTE);
    assert.equal((await start("192.0.2.200")).status, 429);
    assert.equal(mail.to(email).length, 30);
    clock.advance(8 * 60 * MINUTE);
    assert.equal((await start("192.0.2.200")).status, 202);
  });

  it("counts starts and checks across an IPv6 /64, independently of the next /64", async () => {
    for (let i = 0; i < 20; i++) {
      assert.equal((await startSignIn(`person${i}@example.com`, { ip: `2001:db8:0:1::${i}` })).status, 202);
    }
    assert.equal((await startSignIn("next@example.com", { ip: "2001:0db8:0:1::ffff" })).status, 429);
    const next = await startSignIn("next@example.com", { ip: "2001:db8:0:2::1" });
    assert.equal(next.status, 202);
    for (let i = 0; i < 30; i++) {
      assert.equal((await verify("unknown", "00000000", `2001:db8:0:1::${i}`)).json.error, "unknown_challenge");
    }
    const code = mail.codeFor("next@example.com");
    assert.equal((await verify(next.json.challengeId, code, "2001:db8:0:1::99")).status, 429);
    assert.equal((await verify(next.json.challengeId, code, "2001:db8:0:2::1")).status, 200);
  });

  it("a failed volume counter cannot strand a code already in the inbox", async t => {
    db().run(`CREATE TEMP TRIGGER no_mail_count BEFORE INSERT ON rate_counters
              WHEN NEW.rule = 'signin_mail' BEGIN SELECT RAISE(ABORT, 'count unavailable'); END`);
    const warn = t.mock.method(console, "warn", () => {});
    const email = "count@example.com";
    const sent = await startSignIn(email);
    assert.equal(sent.status, 202);
    assert.equal((await verify(sent.json.challengeId, mail.codeFor(email))).status, 200);
    assert.equal(warn.mock.callCount(), 1);
  });

  it("unusually high mail volume logs once without stopping sign-ins", async t => {
    const warn = t.mock.method(console, "warn", () => {});
    await startSignIn("one@example.com");
    db().run("UPDATE rate_counters SET count = 999 WHERE rule = 'signin_mail'");
    for (const email of ["two@example.com", "three@example.com"]) {
      assert.equal((await startSignIn(email)).status, 202);
    }
    assert.equal(warn.mock.callCount(), 1);
    assert.doesNotMatch(String(warn.mock.calls[0]!.arguments), /@/);
  });

  it("20 starts per IP every 15 minutes", async () => {
    for (let i = 0; i < 20; i++) {
      assert.equal((await startSignIn(`person${i}@example.com`, { ip: "192.0.2.50" })).status, 202);
    }
    assert.equal((await startSignIn("person20@example.com", { ip: "192.0.2.50" })).json.error, "rate_limited");
    assert.equal((await startSignIn("person20@example.com", { ip: "192.0.2.51" })).status, 202);
  });

  it("30 code checks per IP every 15 minutes", async () => {
    const challenges: string[] = [];
    for (let i = 0; i < 10; i++) challenges.push((await startSignIn(`hal${i}@example.com`)).json.challengeId);
    // 10 codes × 3 wrong tries: 30 checks, all allowed from one IP.
    for (const id of challenges) {
      for (let t = 0; t < 3; t++) assert.equal((await verify(id, "ZZZZZZZZ", "192.0.2.77")).json.error, "wrong_code");
    }
    const over = await verify(challenges[0]!, mail.codeFor("hal0@example.com"), "192.0.2.77");
    assert.equal(over.status, 429);
    assert.equal(over.json.error, "rate_limited");
    // Another IP can still use that code: its tries weren't used up.
    assert.equal((await verify(challenges[0]!, mail.codeFor("hal0@example.com"), "192.0.2.78")).status, 200);
  });

  it("a request without the address nginx passes on is refused", async () => {
    const answer = await call("POST", "/v1/signin/start", {
      body: { email: "nia@example.com" },
      headers: { "idempotency-key": freshKey(), "x-real-ip": "" },
    });
    assert.equal(answer.json.error, "no_client_address");
  });
});

describe("sessions", () => {
  it("a revoked session refused, while the account's other sessions go on", async () => {
    const laptop = await signIn("ivy@example.com");
    clock.advance(2 * MINUTE);
    const desktop = await signIn("ivy@example.com");

    const listed = await call("GET", "/v1/sessions", { token: desktop });
    assert.equal(listed.json.sessions.length, 2);
    const laptopSession = listed.json.sessions.find((s: any) => !s.current);
    assert.equal(laptopSession.label, "Test Mac");

    assert.equal((await call("DELETE", `/v1/sessions/${laptopSession.id}`, { token: desktop })).status, 204);
    const refused = await call("GET", "/v1/me", { token: laptop });
    assert.equal(refused.status, 401);
    assert.equal(refused.json.error, "signed_out");
    assert.equal((await call("GET", "/v1/me", { token: desktop })).status, 200);
    assert.equal((await call("GET", "/v1/sessions", { token: desktop })).json.sessions.length, 1);

    // Someone else's session can't be revoked.
    const other = await signIn("jo@example.com");
    const mine = (await call("GET", "/v1/sessions", { token: desktop })).json.sessions[0].id;
    assert.equal((await call("DELETE", `/v1/sessions/${mine}`, { token: other })).status, 404);
    assert.equal((await call("GET", "/v1/me", { token: desktop })).status, 200);
  });

  it("a desktop session doesn't expire: still signed in a year on", async () => {
    const token = await signIn("kai@example.com");
    clock.advance(365 * 24 * 60 * MINUTE);
    assert.equal((await call("GET", "/v1/me", { token })).status, 200);
  });
});

describe("moving a setup sign-in", () => {
  const setupId = "set_abcdefghijklmnopqrstuv";
  const email = "ada@example.com";
  async function check(address: string, setup: string, recover = false, wrong = false) {
    clock.advance(2 * MINUTE);
    const { json } = await startSignIn(address);
    const body = {
      challengeId: json.challengeId, code: wrong ? "00000000" : mail.codeFor(address), setupId: setup, holder: (recover ? "b" : "a").repeat(43),
      ...(recover ? { token: "kas_" + "x".repeat(43) } : {}),
    };
    return call("POST", recover ? "/v1/signin/recover" : "/v1/signin/verify", { body });
  }

  it("only a verified code for the same account replaces this setup's bearer", async () => {
    const old = (await check(email, setupId)).json;
    const other = (await check(email, "set_abcdefghijklmnopqrstuw")).json;
    assert.equal((await check(email, setupId, true, true)).json.error, "wrong_code");
    assert.equal((await check("wrong@example.com", setupId, true)).status, 409);
    assert.equal((await check("wrong@example.com", setupId)).status, 409);
    assert.equal(count("accounts"), 1);
    assert.equal((await call("GET", "/v1/me", { token: old.token })).status, 200);
    const replacement = await check(email, setupId, true);
    assert.equal(replacement.status, 200);
    assert.equal(replacement.json.account.id, old.account.id);
    assert.notEqual(replacement.json.sessionId, old.sessionId);
    assert.equal((await call("POST", "/v1/licence/checkout", { token: old.token, body: { billing: "monthly" } })).status, 401);
    assert.equal((await call("GET", "/v1/me", { token: other.token })).status, 200);
    assert.equal((await call("GET", "/v1/me", { token: replacement.json.token })).json.sessionId, replacement.json.sessionId);
  });

  it("a different legacy mailbox cannot take over a setup or retire either session", async () => {
    const a = await signIn(email);
    const b = await signIn("other@example.com");
    const current = async (token: string) => (await call("GET", "/v1/me", { token })).json;
    const before = await Promise.all([current(a), current(b)]);
    assert.notEqual(before[0].account.id, before[1].account.id);
    const attempt = await check("other@example.com", setupId, true);
    assert.equal(attempt.status, 409);
    assert.deepEqual(await Promise.all([current(a), current(b)]), before);
    assert.equal((await call("POST", "/v1/signin/holder", { body: { setupId } })).json.holder, null);
  });

  it("a legacy session registers its setup before recovery", async () => {
    const token = await signIn(email);
    assert.equal((await check("wrong@example.com", setupId, true)).status, 409);
    assert.equal(count("accounts"), 1);
    assert.equal((await check(email, setupId, true)).status, 409);
    const bound = await call("GET", "/v1/me", { token, headers: { "kuvo-account-holder": setupId + " " + "a".repeat(43) } });
    assert.equal(bound.status, 200);
    const recovered = await check(email, setupId, true);
    assert.equal(recovered.status, 200);
    assert.equal(recovered.json.account.id, bound.json.account.id);
    assert.equal((await call("GET", "/v1/me", { token })).status, 401);
  });
});
