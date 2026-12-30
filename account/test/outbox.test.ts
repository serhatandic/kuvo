// Mail the service sends by itself is written down with what it tells of, and sent apart: a mail outage
// holds up no payment, and a crash loses no mail and sends none twice.
import assert from "node:assert/strict";
import { afterEach, beforeEach, it } from "node:test";
import { mainComputerHeldMail, ResendMailer } from "../src/mail.ts";
import { FakeResend } from "./fake-resend.ts";
import { buy, call, clock, creem, DAY, db, deliver, deps, hold, HOUR, mail, MINUTE, minuteJob, overview, pay, post, registerMachine, restart, sendPost, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

let resend: FakeResend;
beforeEach(async () => { resend = new FakeResend(clock); await resend.start(); });
afterEach(() => resend.stop());

const join = (email: string) => call("POST", "/v1/waitlist", { body: { email, plan: "starter" }, ip: "198.51.100.7" });
const waiting = () => db().get<{ n: number }>("SELECT COUNT(*) AS n FROM outbox")!.n;
const roomMails = () => mail.sent.filter((m) => m.subject.startsWith("There's room")).map((m) => m.to);

it("while no mail gets out, the minute's work goes on without waiting for any", async () => {
  await setCapacity(1);
  const token = await signIn("payer@example.com");
  const { subscriptionId } = await buy(token, "starter");
  for (let i = 0; i < 10; i++) await join(`w${i}@example.com`);
  post.held = true;
  await setCapacity(60);
  // A mail provider that never answers.
  let asked = 0;
  deps().mailer = { keyLifetimeMs: 0, send: () => { asked++; return new Promise(() => {}); } };
  creem().sub(subscriptionId).status = "canceled";
  clock.at = creem().sub(subscriptionId).periodEnd + 2 * HOUR;
  await minuteJob();
  assert.equal(asked, 0);
  assert.equal((await overview()).liveUnits, 0, "the subscription's end was read and applied");
  assert.ok(waiting() >= 10);
});

it("one round asks a provider that doesn't answer once, and sends ten at most", async () => {
  for (let i = 0; i < 10; i++) await join(`w${i}@example.com`);
  for (let i = 10; i < 15; i++) await call("POST", "/v1/waitlist", { body: { email: `w${i}@example.com`, plan: "starter" }, ip: "198.51.100.8" });
  post.held = true;
  await setCapacity(60);
  assert.equal(waiting(), 15);
  let asked = 0;
  deps().mailer = { keyLifetimeMs: 0, send: async () => { asked++; throw new TypeError("fetch failed"); } };
  post.held = false;
  await sendPost();
  assert.equal(asked, 1);
  deps().mailer = mail;
  mail.sent = [];
  await sendPost();
  assert.equal(mail.sent.length, 10);
  clock.advance(MINUTE);
  for (let i = 0; i < 2; i++) await sendPost();
  assert.deepEqual([roomMails().length, new Set(roomMails()).size, waiting()], [15, 15, 0]);
});

it("a crash after someone's turn is written down, or after their mail went out, neither loses nor repeats it", async () => {
  await join("crash@example.com");
  post.held = true;
  await setCapacity(1);
  assert.deepEqual((await overview()).waitlist, { waiting: 0, notified: 1 });
  deps().mailer = new ResendMailer("test", deps().config.mailFrom, resend.endpoint);
  await restart();
  // Sent, and the service stops before it hears so.
  resend.outcome = () => "answer-lost";
  post.held = false;
  await sendPost();
  assert.deepEqual([resend.inbox.length, waiting()], [1, 1]);
  resend.outcome = () => "ok";
  await restart();
  clock.advance(2 * MINUTE);
  await minuteJob();
  assert.equal(resend.asked.length, 2, "asked again under the same key");
  assert.deepEqual([resend.inbox.map((m) => m.to), waiting()], [["crash@example.com"], 0]);
});

it("a room mail that can't go out for ten minutes isn't sent late: the next in line hears, and they keep their place", async () => {
  await join("late@example.com");
  post.held = true;
  await setCapacity(1);
  const token = await signIn("buyer@example.com");
  await hold(token, "starter");
  post.held = false;
  await sendPost();
  assert.deepEqual(roomMails(), [], "the room is taken: nothing to tell");
  assert.deepEqual((await overview()).waitlist, { waiting: 1, notified: 0 });
  clock.advance(5 * MINUTE);
  await minuteJob();
  assert.deepEqual(roomMails(), ["late@example.com"]);
});

it("a mail about a plan is tried again for days, then given up", async () => {
  await setCapacity(1);
  const token = await signIn("failed@example.com");
  const { subscriptionId } = await buy(token, "starter");
  let asked = 0;
  deps().mailer = { keyLifetimeMs: 0, send: async () => { asked++; throw new TypeError("fetch failed"); } };
  await deliver(creem().setStatus(subscriptionId, "past_due"));
  assert.equal(waiting(), 1);
  for (let hour = 0; hour < 71; hour++) { clock.advance(HOUR); await sendPost(); }
  assert.ok(asked > 5 && asked < 30, `${asked}`);
  assert.equal(waiting(), 1);
  clock.advance(DAY);
  await sendPost();
  assert.equal(waiting(), 0);
});

it("the service stops right after a failed payment is written down: its buyer still hears of it, once, with the link if Creem gives one", async () => {
  await setCapacity(2);
  const failed = () => mail.sent.filter((m) => m.subject.startsWith("Payment failed"));
  const linked = await buy(await signIn("linked@example.com"), "starter");
  await deliver(creem().setStatus(linked.subscriptionId, "past_due"));
  await sendPost();
  assert.match(failed()[0]!.text, /creem\.io\/portal/);
  // Creem is being asked for the link when it stops.
  const { subscriptionId } = await buy(await signIn("stopped@example.com"), "starter");
  let reached!: () => void;
  const asked = new Promise<void>((resolve) => { reached = resolve; });
  deps().creem.portalLink = () => { reached(); return new Promise(() => {}); };
  const event = creem().setStatus(subscriptionId, "past_due");
  void deliver(event).catch(() => {});
  await asked;
  await restart();
  assert.equal((await deliver(event)).status, 200);
  clock.advance(2 * MINUTE);
  await minuteJob();
  await sendPost();
  assert.deepEqual(failed().map((m) => m.to), ["linked@example.com", "stopped@example.com"]);
});

it("a mail that waited isn't sent once it's no longer so: paid again, or back on a plan", async () => {
  await setCapacity(3);
  const { subscriptionId: paid } = await buy(await signIn("paid@example.com"), "starter");
  const licence = await signIn("licence@example.com");
  const bought = await call("POST", "/v1/licence/checkout", { token: licence, body: { billing: "monthly" } });
  const old = await pay(bought.json.checkoutUrl);
  post.held = true;
  await deliver(creem().setStatus(paid, "past_due"));
  await deliver(creem().setStatus(old, "canceled"));
  assert.equal(waiting(), 2);
  await deliver(creem().setStatus(paid, "active"));
  await pay((await call("POST", "/v1/licence/checkout", { token: licence, body: { billing: "yearly" } })).json.checkoutUrl);
  mail.sent = [];
  post.held = false;
  clock.advance(2 * MINUTE);
  await sendPost();
  assert.deepEqual([mail.sent.map((m) => m.subject), waiting()], [[], 0]);
});

it("a payment that failed, went through and failed again while mail waited is told of once", async () => {
  await setCapacity(2);
  const { subscriptionId } = await buy(await signIn("again@example.com"), "starter");
  post.held = true;
  for (const status of ["past_due", "active", "past_due"] as const) await deliver(creem().setStatus(subscriptionId, status));
  mail.sent = [];
  post.held = false;
  clock.advance(2 * MINUTE);
  await sendPost();
  assert.deepEqual(mail.sent.map((m) => m.to), ["again@example.com"]);
});

it("the mail that a sandbox stopped isn't sent once its plan was renewed, and is while it's stopped", async () => {
  await setCapacity(3);
  const ends = async (email: string) => {
    const token = await signIn(email);
    const { subscriptionId, sandboxId } = await buy(token, "starter");
    await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "set_abcdefghijklmnopqrstuv" } });
    await minuteJob();
    await registerMachine(sandboxId);
    return subscriptionId;
  };
  const [renews, stays] = [await ends("renews@example.com"), await ends("stays@example.com")];
  post.held = true;
  clock.at = creem().sub(stays).periodEnd + MINUTE;
  // Both stops have been confirmed. A missing renewal event alone no longer means an end.
  for (const id of [renews, stays]) await deliver(creem().setStatus(id, "unpaid"));
  await minuteJob();
  await minuteJob();
  assert.equal(waiting(), 2);
  await deliver(creem().renew(renews));
  mail.sent = [];
  post.held = false;
  await sendPost();
  assert.deepEqual([mail.sent.map((m) => m.to), waiting()], [["stays@example.com"], 0]);
});

it("the mail about an ended sandbox that's still the main computer sends nobody to a Mac", () => {
  const { text } = mainComputerHeldMail("linux@example.com", "starter", clock.now());
  assert.doesNotMatch(text, /Mac/);
  assert.match(text, /another of your computers/);
});
