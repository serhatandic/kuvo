import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { describe, it } from "node:test";
import { createService } from "../src/app.ts";
import { RATE_RULES } from "../src/rate-limits.ts";
import { ADMIN_EMAIL, ADMIN_KEY, admin, boat, buy, call, clock, DAY, db, deps, creem, checkoutIdOf, deliver, freshKey, hold, HOUR, humanCheck,
  mail, minuteJob, pay, setCapacity, signIn, useService } from "./http.ts";

const origin = "http://localhost:8791";
const web = { OWNER_EMAIL: ADMIN_EMAIL, TURNSTILE_SECRET: "test", TURNSTILE_SITE_KEY: "site", MAILER: "resend", RESEND_API_KEY: "test" };
const form = (path: string, fields: Record<string, string>, cookie = "", from = origin) =>
  call("POST", path, { headers: { "content-type": "application/x-www-form-urlencoded", origin: from, cookie },
    rawBody: new URLSearchParams(fields).toString() });
const login = "/v1/signin/web";
const start = (email: string) => form(login, { email, "cf-turnstile-response": "human" });
const field = (text: string, name: string) => {
  const found = text.match(new RegExp('name="' + name + '" value="([^"]+)"'));
  assert.ok(found, text);
  return found[1]!;
};
async function browser() {
  const sent = await start(ADMIN_EMAIL);
  const signed = await form(login, { challenge: field(sent.text, "challenge"), code: mail.codeFor(ADMIN_EMAIL) });
  assert.equal(signed.status, 303, signed.text);
  const header = signed.headers.get("set-cookie")!;
  for (const value of ["HttpOnly", "Secure", "SameSite=Strict", "Path=/admin", "Max-Age=43200"]) assert.ok(header.includes(value));
  const cookie = header.split(";")[0]!;
  const get = (path = "/admin") => call("GET", path, { headers: { cookie } });
  const rentals = await get("/admin/rentals");
  assert.equal(rentals.status, 200);
  const csrf = field(rentals.text, "csrf");
  const toggle = (enabled: string) => form("/admin/rentals", { csrf, enabled }, cookie);
  return { cookie, get, csrf, toggle, rentals };
}

describe("owner panel", () => {
  useService({ ...web, FEEDBACK_TO: "inbox@example.test" }, true, true, undefined, false);

  it("defaults to closed for paid sales and offers only the unused grant to its recipient", async () => {
    await setCapacity(10);
    const email = "grantee@example.test";
    const token = await signIn(email);
    const other = await signIn("other@example.test");
    await admin("POST", "/grants", { email, plan: "starter" });
    const before = creem().calls.length;
    const mine = (await call("GET", "/v1/availability", { token })).json;
    assert.equal(mine.sales, "open");
    assert.deepEqual(mine.plans.map((p: any) => [p.id, p.available, p.paused, p.most]),
      [["starter", true, false, 1], ["pro", false, true, undefined], ["max", false, true, undefined]]);
    assert.equal(mine.licence.available, false);
    for (const session of [undefined, other, "bad-session"]) {
      const view = (await call("GET", "/v1/availability", { token: session })).json;
      assert.equal(view.sales, "paused");
      assert.equal(view.licence.available, false);
      assert.ok(view.plans.every((p: any) => p.paused && !p.available && !p.most));
    }
    assert.equal((await hold(other, "starter")).json.error, "sales_paused");
    assert.equal((await hold(token, "pro")).json.error, "sales_paused");
    assert.equal((await call("POST", "/v1/licence/checkout", { token: other, body: { billing: "monthly" } })).json.error, "sales_paused");
    assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 2 } })).json.error, "sales_paused");
    assert.deepEqual(db().all("SELECT id FROM holds"), []);
    assert.equal((await hold(token, "starter")).json.state, "paid");
    assert.equal((await hold(token, "starter")).json.error, "sales_paused");
    assert.equal((await call("GET", "/v1/availability", { token })).json.sales, "paused");
    assert.equal(creem().calls.length, before);
  });

  it("only mails the owner after the human check and hides recipients and resend limits", async () => {
    humanCheck.accepted = new Set(["human"]);
    await form(login, { email: ADMIN_EMAIL });
    const fake = await start("stranger@example.test");
    assert.equal(mail.sent.length, 0);
    const real = await start(ADMIN_EMAIL);
    const limited = await start(ADMIN_EMAIL);
    for (const other of [fake, limited]) {
      assert.equal(other.status, real.status);
      assert.equal(other.text.replace(field(other.text, "challenge"), ""), real.text.replace(field(real.text, "challenge"), ""));
    }
    assert.equal(mail.sent.length, 1);
    assert.equal(mail.sent[0]?.to, ADMIN_EMAIL);
    assert.equal((await form(login, { challenge: field(fake.text, "challenge"), code: mail.codeFor(ADMIN_EMAIL) })).headers.has("set-cookie"), false);
  });

  it("rejects nonowners, API credentials, wrong methods, bad CSRF and cross-origin posts, then revokes at sign-out", async () => {
    const other = await signIn("other@example.test");
    for (const path of ["/admin", "/admin/rentals", "/admin/health", "/admin/signout"]) {
      for (const token of [undefined, other, ADMIN_KEY]) {
        assert.equal((await call("GET", path, { token })).status, 404);
        assert.equal((await call("POST", path, { token })).status, 404);
      }
      assert.equal((await call("PUT", path)).status, 404);
    }
    const { cookie, csrf, get } = await browser();
    assert.equal((await get()).status, 200);
    assert.equal((await get("/v1/admin/overview")).status, 404);
    assert.equal((await form("/admin/rentals", { csrf: "wrong", enabled: "on" }, cookie)).status, 404);
    assert.equal((await form("/admin/rentals", { csrf, enabled: "on" }, cookie, "https://other.test")).status, 404);
    const out = await form("/admin/signout", { csrf }, cookie);
    assert.match(out.headers.get("set-cookie")!, /Max-Age=0/);
    assert.equal((await get()).status, 404);
  });

  it("rate limits all tabs together without revealing the panel", async () => {
    const { get } = await browser();
    for (let n = 0; n < RATE_RULES.admin_ip.limit; n++) await get("/admin/health");
    assert.equal((await get()).status, 404);
    clock.advance(RATE_RULES.admin_ip.windowMs);
    assert.equal((await get()).status, 200);
  });

  it("checks the current owner, scopes browser credentials and persists the switch across restarts", async () => {
    const { cookie, get, toggle } = await browser();
    assert.equal((await call("GET", "/v1/me", { token: cookie.split("=")[1] })).status, 401);
    assert.equal((await toggle("on")).status, 303);
    createService(deps());
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
    deps().config.ownerEmail = "different@example.test";
    assert.equal((await get()).status, 404);
    assert.equal((await toggle("off")).status, 404);
    deps().config.creem.mode = "test";
    createService(deps());
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
  });

  it("shows the reason and time of an active sales pause without clearing unrelated pauses", async () => {
    const { toggle, get } = await browser();
    await admin("POST", "/pauses", { reason: "Check <capacity>" });
    assert.equal((await toggle("on")).status, 303);
    const page = await get("/admin/rentals");
    assert.match(page.text, /Sales paused at 2026-12-01 09:00 UTC. Check &lt;capacity&gt;/);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
  });

  it("a late checkout cannot create while closed and its event can be retried", async () => {
    const { toggle } = await browser();
    await toggle("on");
    await setCapacity(3);
    const token = await signIn("pending@example.test");
    const checkout = await hold(token, "starter");
    await toggle("off");
    const paid = creem().pay(checkoutIdOf(checkout.json.checkoutUrl));
    for (const event of paid.events) assert.equal((await deliver(event)).status, 503);
    await minuteJob();
    assert.deepEqual(db().all("SELECT id FROM sandboxes"), []);
    await toggle("on");
    for (const event of paid.events) assert.equal((await deliver(event)).status, 200);
    assert.equal(db().all("SELECT id FROM sandboxes").length, 1);
  });

  it("enforces the session lifetime on the server", async () => {
    const { get } = await browser();
    clock.advance(12 * HOUR);
    assert.equal((await get()).status, 404);
  });

  it("the existing overview counts plans, included licences per person and active paid licences", async () => {
    const { get, toggle } = await browser();
    await toggle("on");
    await setCapacity(8);
    const token = await signIn("buyer@example.test");
    await buy(token, "pro");
    await buy(token, "pro");
    const buyer = await signIn("work@example.test");
    const order = await call("POST", "/v1/licence/checkout", { token: buyer, body: { billing: "yearly" } });
    await pay(order.json.checkoutUrl);
    await minuteJob();
    const summary = (await admin("GET", "/overview")).json;
    assert.equal(summary.accounts, 3);
    assert.equal(summary.openRentals, 2);
    assert.equal(summary.salesByPlan.pro.monthly, 2);
    assert.equal(summary.includedLicences, 1);
    assert.equal(summary.licences.yearly, 1);
    const page = (await get()).text;
    assert.match(page, /2 open rentals/);
    assert.match(page, /Medium<\/dt><dd>2/);
    assert.match(page, /Yearly<\/dt><dd>1/);
    assert.doesNotMatch(page, /@example.test/);
  });

  it("counts accepted feedback once across retries, without rendering outbox data", async () => {
    clock.advance(31 * DAY);
    const message = "private text to mail only";
    const send = (key = freshKey()) => call("POST", "/v1/feedback", { body: { message, replyEmail: "private@example.test" },
      headers: { "idempotency-key": key, "kuvo-feedback-install": "a".repeat(32) } });
    await send();
    clock.advance(8 * DAY);
    await send();
    clock.advance(2 * DAY);
    await minuteJob();
    const { get } = await browser();
    mail.failing = true;
    const key = freshKey();
    await send(key);
    await send(key);
    assert.equal(db().all("SELECT id FROM feedback").length, 1);
    const overview = (await get()).text;
    for (const [period, count] of [["24 hours",1],["7 days",2],["30 days",3]]) {
      assert.match(overview, new RegExp("Last " + period + "</dt><dd>" + count + "</dd>"));
    }
    for (const path of ["/admin", "/admin/rentals", "/admin/health"]) {
      assert.doesNotMatch((await get(path)).text, /private text|private@example/);
    }
  });

  it("stops fresh claims and creates after closing, including a sandbox paid for earlier", async () => {
    const { toggle } = await browser();
    assert.equal((await toggle("on")).status, 303);
    await setCapacity(4);
    const token = await signIn("renter@example.test");
    const rental = async () => {
      const path = "/v1/rentals/" + (await buy(token, "starter")).sandboxId;
      assert.equal((await call("POST", path + "/bind", { token, body: { setupId: "setup" } })).status, 200);
      return path;
    };
    const path = await rental();
    await minuteJob();
    const claim = [...boat().machines.values()][0]!.env.KUVO_RENTAL_CLAIM;
    await rental();
    assert.equal((await toggle("off")).status, 303);
    const computerKey = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
    assert.equal((await call("POST", path + "/claim", { body: { computerKey, claim } })).json.error, "sales_paused");
    await minuteJob();
    assert.equal(boat().machines.size, 1);
    assert.equal((await hold(token, "starter")).json.error, "sales_paused");
  });
});

for (const override of [false, true]) describe("test payments with override " + override, () => {
  useService({ ...web, CREEM_MODE: "test", OWNER_TEST_RENTALS: override ? "1" : "0" }, true, true, undefined, false);
  it("never opens to the public and only lets the owner test with an explicit override", async () => {
    const { rentals, toggle } = await browser();
    assert.match(rentals.text, /test mode/);
    assert.match(rentals.text, /New paid rentals are off\. Grants still start\./);
    assert.equal((await toggle("on")).status, override ? 303 : 409);
    await setCapacity(4);
    const token = await signIn("other@example.test");
    assert.equal((await hold(token, "starter")).json.error, "sales_paused");
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
    assert.equal((await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } })).json.error, "sales_paused");
    await admin("POST", "/grants", { email: "other@example.test", plan: "starter" });
    const before = creem().calls.length;
    const granted = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: "set_abcdefghijklmnopqrstuv" } });
    assert.equal(granted.json.state, "paid", granted.text);
    await minuteJob();
    assert.equal(boat().machines.size, 1);
    assert.equal(creem().calls.length, before);
    assert.equal((await hold(token, "starter")).json.error, "sales_paused");
    clock.advance(HOUR);
    const owner = await signIn(ADMIN_EMAIL);
    assert.equal((await hold(owner, "starter")).status, override ? 201 : 409);
  });
});
