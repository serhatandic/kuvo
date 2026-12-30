import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { describe, it } from "node:test";
import { createService } from "../src/app.ts";
import { Turnstile } from "../src/human-check.ts";
import { checkFailureRun, openProviderPause } from "../src/pauses.ts";
import { SIGNIN_RULES } from "../src/signin.ts";
import { RATE_RULES } from "../src/rate-limits.ts";
import { raiseAlert } from "../src/spikes.ts";
import { ADMIN_EMAIL, ADMIN_KEY, admin, boat, buy, call, clock, DAY, db, deps, creem, checkoutIdOf, deliver, freshKey, hold, HOUR, humanCheck,
  mail, minuteJob, overview, pay, registerMachine, restart, setCapacity, sign, signIn, startSignIn, testEnv, verify, useService } from "./http.ts";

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
  const toggle = (enabled: string, sale = "rentals") => form(`/admin/${sale}`, { csrf, enabled }, cookie);
  return { cookie, get, csrf, toggle, rentals };
}

const products = testEnv().CREEM_PRODUCTS!;
for (const [problem, settings, reason, closed = ["rentals", "licence"]] of [
  ["a test key in live mode", { CREEM_API_KEY: "creem_test_fake" }, /live.*API key/i],
  ["a live key in owner test mode", { CREEM_MODE: "test", OWNER_TEST_RENTALS: "1", CREEM_API_KEY: "creem_fake" }, /test.*API key/i],
  ["an unrecognized key", { CREEM_API_KEY: "fake" }, /live.*API key/i],
  ["a key with only a prefix", { CREEM_API_KEY: "creem_" }, /live.*API key/i],
  ["a placeholder key", { CREEM_API_KEY: "creem_Placeholder_key" }, /API key/i],
  ["a placeholder key and unset products", { CREEM_API_KEY: "creem_placeholder", CREEM_PRODUCTS: products.replace("prod_pro_yearly", "prod_unset_4") }, /API key.*product ID/i],
  ["an unset product", { CREEM_PRODUCTS: products.replace("prod_pro_yearly", "prod_unset_4") }, /product ID/i, ["rentals"]],
  ["a placeholder licence product", { CREEM_PRODUCTS: products.replace("prod_licence_yearly", "prod_aPLACEHOLDERb") }, /product ID/i, ["licence"]],
  ["an empty webhook secret", { CREEM_WEBHOOK_SECRET: "" }, /webhook secret/i],
  ["a blank webhook secret", { CREEM_WEBHOOK_SECRET: " ".repeat(32) }, /webhook secret/i],
  ["a placeholder webhook secret", { CREEM_WEBHOOK_SECRET: "webhook_placeholder" }, /webhook secret/i],
  ["a placeholder webhook secret with the right prefix and length", { CREEM_WEBHOOK_SECRET: "whsec_Placeholder_0123456789" }, /webhook secret/i],
] as [string, Record<string, string>, RegExp, string[]?][]) describe("Creem with " + problem, () => {
  useService({ ...web, ...settings }, true, true, undefined, false);
  it("closes what it can't sell and explains why the owner cannot reopen it", async () => {
    db().run("UPDATE owner_settings SET new_rentals = ?1, licence_sales = ?1", deps().config.creem.mode);
    await restart();
    const { rentals, toggle } = await browser();
    assert.match(rentals.text, reason);
    const stored = db().get<Record<string, string>>("SELECT new_rentals AS rentals, licence_sales AS licence FROM owner_settings")!;
    const shown = (await call("GET", "/v1/availability")).json;
    for (const sale of ["rentals", "licence"]) {
      const open = !closed.includes(sale);
      assert.equal(stored[sale] !== "off", open, sale);
      assert.equal((await toggle("on", sale)).status, open ? 303 : 409, sale);
      assert.equal(sale === "rentals" ? shown.sales === "open" : shown.licence.onSale, open, sale);
    }
    if ("CREEM_WEBHOOK_SECRET" in settings) {
      const response = await deliver({}, sign("{}", settings.CREEM_WEBHOOK_SECRET));
      assert.equal(response.json.error, "bad_signature");
    }
  });
});

describe("owner panel", () => {
  useService({ ...web, FEEDBACK_TO: "inbox@example.test" }, true, true, undefined, false);

  for (const status of [401, 403]) it(`closes paid rentals if Creem rejects the key with ${status} at startup`, async () => {
    const { get, toggle } = await browser();
    assert.equal((await toggle("on")).status, 303);
    const before = creem().calls.length;
    creem().productSearch = status;
    await restart();
    assert.ok(db().get("SELECT 1 FROM owner_settings WHERE new_rentals = 'off'"));
    const page = await get("/admin/rentals");
    assert.match(page.text, /Creem.*rejected.*API key/i);
    assert.doesNotMatch(page.text, /name="enabled" value="on"|private response/);
    assert.equal((await toggle("on")).status, 409);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
    assert.deepEqual(creem().calls.slice(before), [{ method: "GET", path: "/v1/products/search", body: null }]);
    creem().productSearch = 200;
    await restart();
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
    assert.equal((await toggle("on")).status, 303);
  });

  for (const failure of ["disconnect", 503] as const) it(`logs a Creem ${failure} at startup and leaves sales open`, async (t) => {
    const { toggle } = await browser();
    assert.equal((await toggle("on")).status, 303);
    const errors: string[] = [];
    t.mock.method(console, "error", (...args: unknown[]) => errors.push(args.join(" ")));
    creem().productSearch = failure;
    await restart();
    assert.match(errors.join(" "), /Creem/);
    assert.doesNotMatch(errors.join(" "), /creem_|private response/);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
    assert.equal((await toggle("on")).status, 303);
  });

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

  it("marks owner pages and redirects no-store even before the HTTP server adds its defaults", async () => {
    const service = await createService(deps());
    let cookie = "";
    async function visit(path: string, status: number, fields?: Record<string, string>) {
      const response = await service.handle(new Request(origin + path, {
        method: fields ? "POST" : "GET", headers: { cookie, origin },
        body: fields && new URLSearchParams(fields),
      }), "198.51.100.1");
      assert.equal(response.status, status, path);
      assert.equal(response.headers.get("cache-control"), "no-store", path);
      return response;
    }
    await visit(login, 200);
    const sent = await visit(login, 200, { email: ADMIN_EMAIL, "cf-turnstile-response": "human" });
    const signed = await visit(login, 303, { challenge: field(await sent.text(), "challenge"), code: mail.codeFor(ADMIN_EMAIL) });
    cookie = signed.headers.get("set-cookie")!.split(";")[0]!;
    await visit("/admin", 200);
    await visit("/admin/health", 200);
    const rentals = await visit("/admin/rentals", 200);
    const csrf = field(await rentals.text(), "csrf");
    await visit("/admin/rentals", 303, { csrf, enabled: "on" });
    await visit("/admin/signout", 303, { csrf });
  });

  it("accepts Turnstile answers only for the configured host of each form", async () => {
    const answer = (hostname?: string, success = true) => {
      const json = JSON.stringify({ success, hostname });
      deps().humanCheck = new Turnstile("test", "data:application/json," + encodeURIComponent(json));
    };
    const join = () => call("POST", "/v1/waitlist", { body: { email: "guest@example.test", plan: "starter", turnstileToken: "human" } });
    for (const host of ["kuvo.run", "www.kuvo.run", "localhost.example.test", undefined]) {
      answer(host);
      assert.match((await start(ADMIN_EMAIL)).text, /human check failed/);
    }
    answer("localhost", false);
    assert.match((await start(ADMIN_EMAIL)).text, /human check failed/);
    assert.equal(mail.sent.length, 0);
    answer("localhost");
    await browser();
    assert.equal((await join()).json.error, "human_check_failed");
    answer("www.kuvo.run");
    assert.equal((await join()).status, 202);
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
    await createService(deps());
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
    deps().config.ownerEmail = "different@example.test";
    assert.equal((await get()).status, 404);
    assert.equal((await toggle("off")).status, 404);
    deps().config.creem.mode = "test";
    deps().config.creem.products = new Map([...deps().config.creem.products].map(([key, id]) => [key, id + "_test"]));
    deps().config.creem.webhookSecret = "whsec_other_store_00000000";
    await createService(deps());
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
  });

  it("a form for owner-only testing cannot open public sales after switching to live payments", async () => {
    const liveKey = deps().config.creem.apiKey;
    deps().config.creem.mode = "test";
    deps().config.creem.apiKey = testEnv().CREEM_API_KEY!;
    deps().config.ownerTestRentals = true;
    const { toggle, rentals } = await browser();
    assert.match(rentals.text, /name="enabled" value="on"/);
    deps().config.creem.mode = "live";
    deps().config.creem.apiKey = liveKey;
    await createService(deps());
    assert.equal((await toggle("on")).status, 404);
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

  it("keeps a saved Reopen successful if the waitlist notification fails", async (t) => {
    const { get, cookie, csrf } = await browser();
    await setCapacity(4);
    openProviderPause(deps(), "boat", "failures", "Check rentals");
    const join = await call("POST", "/v1/waitlist", { body: { email: "guest@example.test", plan: "starter" } });
    assert.equal(join.status, 202);
    // Ordinary send failures are already handled. Fail the claim before the mail goes out.
    db().sqlite.exec(`CREATE TEMP TRIGGER fail_claim BEFORE UPDATE OF notified_at ON waitlist
      BEGIN SELECT RAISE(ABORT, 'private failure detail'); END`);
    const errors: string[] = [];
    t.mock.method(console, "error", (...args: unknown[]) => errors.push(args.join(" ")));
    const path = "/admin/rentals";
    const failureRun = field((await get(path)).text, "failureRun");
    const reopened = await form(path, { csrf, enabled: "on", failureRun }, cookie);
    assert.equal(reopened.status, 303);
    assert.equal(reopened.headers.get("location"), path);
    const page = (await get(path)).text;
    assert.match(page, /New paid rentals are on/);
    assert.doesNotMatch(page, /Reopen paid rentals/);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
    assert.match(errors.join(" "), /waitlist/i);
    assert.doesNotMatch(errors.join(" "), /private failure detail|guest@example/);
  });

  it("shows a provider key's trouble on Rentals, with when it was last seen", async () => {
    const { get } = await browser();
    assert.doesNotMatch((await get("/admin/rentals")).text, /Last seen at/);
    await raiseAlert(deps(), "provider_scope", "Boat doesn't accept the account key", "text", undefined, [], false);
    assert.match((await get("/admin/rentals")).text, /Boat doesn(?:'|&#39;|&#x27;)t accept the account key\. Last seen at .* UTC\./);
  });

  it("lets the owner turn off paid rentals without ending a failure pause", async () => {
    const { toggle, get, cookie, csrf } = await browser();
    await toggle("on");
    openProviderPause(deps(), "boat", "failures", "Check rentals");
    const path = "/admin/rentals";
    const paused = (await get(path)).text;
    assert.match(paused, /New paid rentals are on, but sales are paused/);
    assert.match(paused, /name="enabled" value="off">Turn off paid rentals/);
    assert.match(paused, /name="enabled" value="on">Reopen paid rentals/);
    const failureRun = field(paused, "failureRun");
    assert.equal((await form(path, { csrf, enabled: "off", failureRun }, cookie)).status, 303);
    const off = (await get(path)).text;
    assert.match(off, /New paid rentals are off/);
    assert.match(off, /Sales paused at .*Check rentals/);
    assert.doesNotMatch(off, /Turn off paid rentals/);
    assert.match(off, /name="enabled" value="on">Reopen paid rentals/);
    assert.equal(field(off, "failureRun"), failureRun);
    assert.equal((await admin("POST", "/pauses/" + failureRun + "/end")).status, 200);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
  });

  it("reopens only the failure run the owner saw, leaving other pauses and refunds alone", async () => {
    const { toggle, get, cookie, csrf } = await browser();
    await toggle("on");
    await setCapacity(6);
    for (const email of ["first@example.test", "second@example.test"]) {
      const token = await signIn(email);
      const { sandboxId } = await buy(token, "starter");
      await call("POST", "/v1/rentals/" + sandboxId + "/bind", { token, body: { setupId: "setup-" + sandboxId } });
    }
    boat().refuseCreates = { status: 403, code: "api_key_action_forbidden", message: "private body", details: { action: "network.write" } };
    creem().refundAnswers = ["pending"];
    await minuteJob();
    // One run spans every provider. A separate refusal pause also exists on boat.
    const open = () => db().all("SELECT id FROM provider_pauses WHERE kind='failures' AND ended_at IS NULL");
    assert.equal(open().length, 1);
    clock.advance(1000);
    openProviderPause(deps(), "second", "failures", "Same failure run");
    const page = (await get("/admin/rentals")).text;
    assert.match(page, /New paid rentals are on, but sales are paused/);
    assert.match(page, /Sales paused at 2026-12-01 09:00 UTC. Paid sandboxes couldn't be made for 2 different accounts/);
    assert.match(page, /Reopen paid rentals/);
    assert.match(page, /data-label="Last refusal">403 api_key_action_forbidden action=network.write/);
    assert.match(page, /data-label="Refund">Pending/);
    assert.match(page, /data-label="Refund">Refunded/);
    assert.doesNotMatch(page, /private body|refund_payments|@example.test/);
    const path = "/admin/rentals";
    const fields = { csrf, enabled: "on", failureRun: field(page, "failureRun") };
    assert.equal((await form(path, fields)).status, 404);
    assert.equal((await form(path, { ...fields, csrf: "bad" }, cookie)).status, 404);
    assert.equal((await toggle("on")).status, 409, "a pre-pause form cannot reopen");
    deps().config.creem.mode = "test";
    const testPage = await get(path);
    assert.match(testPage.text, /Payments are in test mode/);
    assert.doesNotMatch(testPage.text, /Reopen paid rentals/);
    assert.equal((await form(path, { ...fields, csrf: field(testPage.text, "csrf") }, cookie)).status, 409);
    assert.equal(open().length, 2);
    deps().config.creem.mode = "live";
    const requests = creem().calls.length;
    assert.equal((await form(path, fields, cookie)).status, 303);
    assert.equal(open().length, 0);
    assert.equal(await checkFailureRun(deps()), false, "past failures cannot trip it again");
    assert.equal(creem().calls.length, requests, "no payment or refund action");
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
    const remaining = db().get<{ id: string }>("SELECT id FROM provider_pauses WHERE kind='refused' AND ended_at IS NULL")!;
    assert.match((await get(path)).text, /boat.*paused/i);
    assert.equal((await admin("POST", "/pauses/" + remaining.id + "/end")).status, 200);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
    openProviderPause(deps(), "boat", "failures", "New <incident>");
    assert.equal((await form(path, fields, cookie)).status, 409, "a stale reopen cannot clear a later run");
    assert.equal(open().length, 1);
    assert.match((await get(path)).text, /New &lt;incident&gt;/);
  });

  it("a checkout given out before sales closed gets its sandbox when it's paid after, and the owner is told once", async () => {
    const { toggle } = await browser();
    await toggle("on");
    await setCapacity(3);
    const [soon, late, gone] = await Promise.all(["soon", "late", "gone"].map((name) => signIn(`${name}@example.test`)));
    const held = [await hold(soon!, "starter"), await hold(late!, "starter"), await hold(gone!, "starter")];
    await call("DELETE", `/v1/holds/${held[2]!.json.id}`, { token: gone });
    await toggle("off");
    const paid: string[] = [];
    for (const [i, open] of held.entries()) {
      if (i === 1) { clock.advance(2 * HOUR); await minuteJob(); }
      const payment = creem().pay(checkoutIdOf(open.json.checkoutUrl));
      for (const event of [...payment.events, ...payment.events]) assert.equal((await deliver(event)).status, 200);
      paid.push(payment.subscriptionId);
    }
    assert.deepEqual(db().all<{ subscription_id: string }>("SELECT subscription_id FROM sandboxes WHERE state = 'live' ORDER BY rowid").map((s) => s.subscription_id), paid);
    for (const [i, token] of [soon, late, gone].entries()) {
      assert.equal((await call("GET", `/v1/holds/${held[i]!.json.id}`, { token })).json.state, "paid");
      assert.equal(mail.to(ADMIN_EMAIL).filter((m) => m.text.includes(paid[i]!)).length, 1);
    }
    assert.equal((await hold(soon!, "starter")).json.error, "sales_paused", "nothing new is sold");
  });

  it("a late payment for a checkout never given out survives restart and is fulfilled only on reopening without a second webhook", async () => {
    const { toggle } = await browser();
    await toggle("on");
    await setCapacity(3);
    const token = await signIn("pending@example.test");
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { plan: "max" } })).status, 202);
    const checkout = await hold(token, "starter");
    db().run("UPDATE holds SET offered_in = NULL");
    await toggle("off");
    const paid = creem().pay(checkoutIdOf(checkout.json.checkoutUrl));
    for (const event of paid.events) assert.equal((await deliver(event)).status, 200);
    assert.equal(db().get("SELECT 1 FROM waitlist WHERE email = 'pending@example.test'"), undefined);
    await restart();
    await minuteJob();
    assert.deepEqual(db().all("SELECT id FROM sandboxes"), []);
    assert.equal(mail.to(ADMIN_EMAIL).filter(m => m.text.includes(paid.subscriptionId)).length, 1);
    await toggle("on");
    await minuteJob();
    const sold = () => db().all<{ subscription_id: string }>("SELECT subscription_id FROM sandboxes").map(s => s.subscription_id);
    assert.deepEqual(sold(), [paid.subscriptionId]);
    for (const event of paid.events) assert.equal((await deliver(event)).status, 200);
    assert.deepEqual(sold(), [paid.subscriptionId]);
  });

  async function deferredPayment() {
    const { toggle } = await browser();
    await toggle("on");
    await setCapacity(2);
    const token = await signIn("deferred@example.test");
    const setupId = "set_abcdefghijklmnopqrstuv";
    const checkout = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId } });
    assert.equal(checkout.status, 201);
    db().run("UPDATE holds SET offered_in = NULL");
    await toggle("off");
    const id = await pay(checkout.json.checkoutUrl);
    const subscription = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0];
    assert.equal((await subscription()).sandbox, null);
    const reopen = async () => assert.equal((await toggle("on")).status, 303);
    return { id, token, subscription, reopen };
  }

  it("a deferred payment canceled without an event serves the paid month and never renews", async () => {
    const { id, token, subscription, reopen } = await deferredPayment();
    const end = creem().sub(id).periodEnd;
    creem().setStatus(id, "canceled");
    await reopen();
    await minuteJob();
    const plan = await subscription();
    assert.equal(plan.status, "canceled");
    assert.equal(plan.periodEnd, new Date(end).toISOString());
    assert.equal(plan.sandbox.endsAt, plan.periodEnd, "the buyer sees the last paid day");
    assert.equal(plan.sandboxes.length, 1);
    assert.equal(boat().machines.size, 1);
    await registerMachine(plan.sandbox.id);
    const paid = async () => (await call("GET", "/v1/rentals/" + plan.sandbox.id, { token })).json.paid;
    clock.at = end - 1;
    assert.equal(await paid(), true);
    clock.at = end;
    assert.equal(await paid(), false);
    assert.equal((await subscription()).sandbox.endsAt, plan.periodEnd, "the date stays visible until the minute job marks it ended");
    await minuteJob();
    assert.equal(await paid(), false);
    assert.equal((await subscription()).sandbox.state, "ended");
    clock.advance(DAY);
    await minuteJob();
    assert.equal((await subscription()).sandbox.state, "ended");
    assert.equal(creem().sub(id).status, "canceled");
    assert.equal(creem().payments.size, 1);
  });

  for (const reversal of ["refunded", "charged back", "charged back while still active"] as const) it(`a deferred payment ${reversal} without an event never creates a sandbox or machine`, async () => {
    const { id, subscription, reopen } = await deferredPayment();
    if (reversal === "refunded") creem().refund(id);
    else {
      if (reversal === "charged back") creem().setStatus(id, "canceled");
      [...creem().payments.values()][0]!.status = "chargedBack";
    }
    await reopen();
    await minuteJob();
    await restart();
    await deliver(creem().updated(id));
    await minuteJob();
    assert.deepEqual([db().all("SELECT id FROM sandboxes").length, boat().machines.size], [0, 0]);
    assert.equal(boat().calls.some(c => c.method === "POST" && c.path === "/sandboxes"), false);
    assert.equal((await subscription()).sandbox, null);
  });

  it("a deferred payment already canceled when sales reopen waits for its charge to be visible", async () => {
    const { id, subscription, reopen } = await deferredPayment();
    await deliver(creem().setStatus(id, "canceled"));
    const [charge] = creem().payments.values();
    creem().payments.clear();
    await reopen();
    await minuteJob();
    assert.equal((await subscription()).sandbox, null);
    assert.equal(boat().machines.size, 0);
    creem().payments.set(charge!.id, charge!);
    await minuteJob();
    assert.equal((await subscription()).sandboxes.length, 1);
    assert.equal(boat().machines.size, 1);
  });

  it("requests from the app cannot replace an owner panel code or consume its email allowance", async () => {
    const web = await start(ADMIN_EMAIL);
    const code = mail.codeFor(ADMIN_EMAIL);
    clock.advance(60_000);
    const app = await startSignIn(ADMIN_EMAIL);
    const appCode = mail.codeFor(ADMIN_EMAIL);
    assert.equal((await form(login, { challenge: field(web.text, "challenge"), code })).status, 303);
    assert.equal((await verify(app.json.challengeId, appCode)).status, 200);
    for (let i = 1; i < SIGNIN_RULES.perDay; i++) {
      clock.advance(16 * 60_000);
      assert.equal((await startSignIn(ADMIN_EMAIL)).status, 202);
    }
    assert.equal((await startSignIn(ADMIN_EMAIL)).status, 429);
    await browser();
  });

  it("enforces the session lifetime on the server", async () => {
    const { get } = await browser();
    clock.advance(12 * HOUR);
    assert.equal((await get()).status, 404);
  });

  it("the existing overview counts plans, included licences per person and active paid licences", async () => {
    const { get, toggle } = await browser();
    await toggle("on");
    await toggle("on", "licence");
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

  it("after closing, starts only what was bought through a checkout given out while it was open", async () => {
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
    db().run("UPDATE holds SET offered_in = NULL");
    assert.equal((await toggle("off")).status, 303);
    const computerKey = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
    assert.equal((await call("POST", path + "/claim", { body: { computerKey, claim } })).json.error, "sales_paused");
    await minuteJob();
    assert.equal(boat().machines.size, 1);
    assert.equal((await hold(token, "starter")).json.error, "sales_paused");
    // Those bought through a checkout given out while it was open are made and join all the same.
    db().run("UPDATE holds SET offered_in = 'live'");
    assert.equal((await call("POST", path + "/claim", { body: { computerKey, claim } })).status, 200);
    await minuteJob();
    assert.equal(boat().machines.size, 2);
  });
});

describe("the sandbox balance reserve", () => {
  useService({ ...web, CREEM_MODE: "test", OWNER_TEST_RENTALS: "1" }, true, true, undefined, false);

  it("the owner can test with no funds, but a refused start still pauses sales", async () => {
    const { toggle } = await browser();
    assert.equal((await toggle("on")).status, 303);
    await setCapacity(4);
    const owner = await signIn(ADMIN_EMAIL);
    await buy(owner, "starter");
    boat().limits.wallet.balanceDollars = 0;
    await minuteJob();
    assert.deepEqual((await overview()).providerPauses, []);
    assert.equal((await hold(owner, "starter")).status, 201);

    boat().limits.canStart = false;
    await minuteJob();
    assert.equal((await hold(owner, "starter")).json.error, "sales_paused");
    assert.deepEqual((await overview()).providerPauses.map((p: any) => p.kind), ["refused"]);
  });

  it("an existing balance pause stops applying only while the owner tests", async () => {
    const { get, toggle } = await browser();
    await setCapacity(4);
    const owner = await signIn(ADMIN_EMAIL);
    assert.equal((await toggle("on")).status, 303);
    await buy(owner, "starter");
    boat().limits.wallet.balanceDollars = 0;
    await minuteJob();
    assert.deepEqual((await overview()).providerPauses, []);
    assert.equal((await toggle("off")).status, 303);
    await minuteJob();
    assert.match((await get("/admin/rentals")).text, /seven days of reserved compute/);

    assert.equal((await toggle("on")).status, 303);
    assert.equal((await call("GET", "/v1/availability", { token: owner })).json.sales, "open");
    assert.equal((await hold(owner, "starter")).status, 201);
    assert.doesNotMatch((await get("/admin/rentals")).text, /seven days of reserved compute/);

    deps().config.creem.mode = "live";
    db().run("UPDATE owner_settings SET new_rentals = 'live'");
    assert.equal((await hold(owner, "starter")).json.error, "sales_paused", "before another limits check");
    assert.match((await get("/admin/rentals")).text, /seven days of reserved compute/);
  });
});

for (const override of [false, true]) describe("test payments with override " + override, () => {
  useService({ ...web, CREEM_MODE: "test", OWNER_TEST_RENTALS: override ? "1" : "0" }, true, true, undefined, false);
  it("never opens to the public and only lets the owner test with an explicit override", async () => {
    const { rentals, toggle } = await browser();
    assert.match(rentals.text, /test mode/);
    assert.match(rentals.text, /New paid rentals are off\. Grants and checkouts already opened still start\./);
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
