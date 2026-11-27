import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { call, freshKey, signIn, startSignIn, verify } from "./http.ts";
import { clock, mail } from "./worker.ts";

const MINUTE = 60_000;

describe("signing in by email code", () => {
  it("sign-in happy path: a code by mail, typed loosely, gives a session and makes the account", async () => {
    const started = await startSignIn("Ada@Example.com ");
    expect(started.status).toBe(202);
    expect(started.json).toEqual({
      challengeId: expect.stringMatching(/^chl_/),
      expiresAt: new Date(clock.now() + 10 * MINUTE).toISOString(),
      resendAt: new Date(clock.now() + MINUTE).toISOString(),
    });
    const code = mail.codeFor("ada@example.com");
    expect(code).toMatch(/^[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{8}$/);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM accounts").first("n")).toBe(0);

    const typed = `${code.slice(0, 4).toLowerCase()} - ${code.slice(4)}`;
    const verified = await verify(started.json.challengeId, typed);
    expect(verified.status).toBe(200);
    expect(verified.json.account).toMatchObject({ email: "ada@example.com", created: true });

    const me = await call("GET", "/v1/me", { token: verified.json.token });
    expect(me.json.account).toEqual({ id: verified.json.account.id, email: "ada@example.com" });

    // One use only.
    expect((await verify(started.json.challengeId, code)).json.error).toBe("code_used");

    // Nothing readable is stored: no code, no token.
    const challenge = await env.DB.prepare("SELECT code_hmac FROM signin_challenges").first<{ code_hmac: string }>();
    expect(challenge?.code_hmac).not.toContain(code);
    const session = await env.DB.prepare("SELECT token_hash FROM sessions").first<{ token_hash: string }>();
    expect(session?.token_hash).not.toBe(verified.json.token);

    // Signing in again finds the same account.
    clock.advance(2 * MINUTE);
    const again = await startSignIn("ada@example.com");
    const second = await verify(again.json.challengeId, mail.codeFor("ada@example.com"));
    expect(second.json.account).toEqual({ id: verified.json.account.id, email: "ada@example.com", created: false });
  });

  it("the wrong code five times ends the code, even for the right one after", async () => {
    const started = await startSignIn("bea@example.com");
    const code = mail.codeFor("bea@example.com");
    for (let left = 4; left >= 0; left--) {
      const wrong = await verify(started.json.challengeId, "ZZZZZZZZ");
      expect(wrong.status).toBe(400);
      expect(wrong.json).toEqual({ error: "wrong_code", attemptsLeft: left });
    }
    const right = await verify(started.json.challengeId, code);
    expect(right.status).toBe(429);
    expect(right.json.error).toBe("too_many_attempts");
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM accounts").first("n")).toBe(0);
  });

  it("an expired code is refused after ten minutes", async () => {
    const started = await startSignIn("cy@example.com");
    clock.advance(10 * MINUTE);
    const late = await verify(started.json.challengeId, mail.codeFor("cy@example.com"));
    expect(late.json.error).toBe("code_expired");
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM accounts").first("n")).toBe(0);
  });

  it("resend too soon is refused for 60 seconds, then a new code replaces the old one", async () => {
    const first = await startSignIn("dee@example.com");
    const firstCode = mail.codeFor("dee@example.com");
    clock.advance(59_000);
    const early = await startSignIn("dee@example.com");
    expect(early.status).toBe(429);
    expect(early.json.error).toBe("code_recently_sent");
    expect(early.headers.get("retry-after")).toBe("1");
    expect(mail.to("dee@example.com")).toHaveLength(1);

    clock.advance(1_000);
    const second = await startSignIn("dee@example.com");
    expect(second.status).toBe(202);
    expect(mail.to("dee@example.com")).toHaveLength(2);
    expect((await verify(first.json.challengeId, firstCode)).json.error).toBe("code_replaced");
    expect((await verify(second.json.challengeId, mail.codeFor("dee@example.com"))).status).toBe(200);
  });

  it("the same answer for unknown and known emails", async () => {
    await signIn("known@example.com");
    clock.advance(2 * MINUTE);
    const known = await startSignIn("known@example.com");
    const unknown = await startSignIn("unknown@example.com");
    expect(known.status).toBe(unknown.status);
    expect(Object.keys(known.json).sort()).toEqual(Object.keys(unknown.json).sort());
    expect(known.json.expiresAt).toBe(unknown.json.expiresAt);
    expect(known.json.resendAt).toBe(unknown.json.resendAt);
    expect(mail.to("known@example.com")).toHaveLength(2);
    expect(mail.to("unknown@example.com")).toHaveLength(1);
  });

  it("a retried start with the same idempotency key sends one mail and gives the same answer", async () => {
    const key = freshKey();
    const first = await startSignIn("eve@example.com", { key });
    const retry = await startSignIn("eve@example.com", { key });
    expect(retry.status).toBe(202);
    expect(retry.json).toEqual(first.json);
    expect(mail.to("eve@example.com")).toHaveLength(1);
    expect((await startSignIn("other@example.com", { key })).json.error).toBe("idempotency_key_reused");
    expect((await call("POST", "/v1/signin/start", { body: { email: "eve@example.com" } })).json.error).toBe(
      "missing_idempotency_key",
    );
  });

  it("a code that couldn't be mailed is forgotten, so trying again sends one at once", async () => {
    const key = freshKey();
    mail.failing = true;
    expect((await startSignIn("fay@example.com", { key })).json.error).toBe("mail_unavailable");
    mail.failing = false;
    const retry = await startSignIn("fay@example.com", { key });
    expect(retry.status).toBe(202);
    expect((await verify(retry.json.challengeId, mail.codeFor("fay@example.com"))).status).toBe(200);
  });
});

describe("rate limits", () => {
  it("5 starts per email every 15 minutes", async () => {
    for (let i = 0; i < 5; i++) {
      expect((await startSignIn("gus@example.com", { ip: `192.0.2.${i + 1}` })).status).toBe(202);
      clock.advance(MINUTE);
    }
    const sixth = await startSignIn("gus@example.com", { ip: "192.0.2.99" });
    expect(sixth.status).toBe(429);
    expect(sixth.json.error).toBe("rate_limited");
    expect(Number(sixth.headers.get("retry-after"))).toBeGreaterThan(0);
    clock.advance(15 * MINUTE);
    expect((await startSignIn("gus@example.com", { ip: "192.0.2.99" })).status).toBe(202);
  });

  it("20 starts per IP every 15 minutes", async () => {
    for (let i = 0; i < 20; i++) {
      expect((await startSignIn(`person${i}@example.com`, { ip: "192.0.2.50" })).status).toBe(202);
    }
    expect((await startSignIn("person20@example.com", { ip: "192.0.2.50" })).json.error).toBe("rate_limited");
    expect((await startSignIn("person20@example.com", { ip: "192.0.2.51" })).status).toBe(202);
  });

  it("30 code checks per IP every 15 minutes", async () => {
    const challenges: string[] = [];
    for (let i = 0; i < 10; i++) challenges.push((await startSignIn(`hal${i}@example.com`)).json.challengeId);
    // 10 codes × 3 wrong tries: 30 checks, all allowed from one IP.
    for (const id of challenges) {
      for (let t = 0; t < 3; t++) expect((await verify(id, "ZZZZZZZZ", "192.0.2.77")).json.error).toBe("wrong_code");
    }
    const over = await verify(challenges[0]!, mail.codeFor("hal0@example.com"), "192.0.2.77");
    expect(over.status).toBe(429);
    expect(over.json.error).toBe("rate_limited");
    // Another IP can still use that code: its tries weren't used up.
    expect((await verify(challenges[0]!, mail.codeFor("hal0@example.com"), "192.0.2.78")).status).toBe(200);
  });
});

describe("sessions", () => {
  it("a revoked session refused, while the account's other sessions go on", async () => {
    const laptop = await signIn("ivy@example.com");
    clock.advance(2 * MINUTE);
    const desktop = await signIn("ivy@example.com");

    const listed = await call("GET", "/v1/sessions", { token: desktop });
    expect(listed.json.sessions).toHaveLength(2);
    const laptopSession = listed.json.sessions.find((s: any) => !s.current);
    expect(laptopSession.label).toBe("Test Mac");

    expect((await call("DELETE", `/v1/sessions/${laptopSession.id}`, { token: desktop })).status).toBe(204);
    const refused = await call("GET", "/v1/me", { token: laptop });
    expect(refused.status).toBe(401);
    expect(refused.json.error).toBe("signed_out");
    expect((await call("GET", "/v1/me", { token: desktop })).status).toBe(200);
    expect((await call("GET", "/v1/sessions", { token: desktop })).json.sessions).toHaveLength(1);

    // Someone else's session can't be revoked.
    const other = await signIn("jo@example.com");
    const mine = (await call("GET", "/v1/sessions", { token: desktop })).json.sessions[0].id;
    expect((await call("DELETE", `/v1/sessions/${mine}`, { token: other })).status).toBe(404);
    expect((await call("GET", "/v1/me", { token: desktop })).status).toBe(200);
  });
});
