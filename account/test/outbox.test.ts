// Mail the service sends by itself is written down with what it tells of, and sent apart: a mail outage
// holds up no payment, and a crash loses no mail and sends none twice.
import assert from "node:assert/strict";
import { afterEach, beforeEach, it } from "node:test";
import { mainComputerHeldMail, ResendMailer } from "../src/mail.ts";
import { FakeResend } from "./fake-resend.ts";
import { buy, call, clock, creem, DAY, db, deliver, deps, hold, HOUR, mail, MINUTE, minuteJob, overview, post, restart, sendPost, setCapacity, signIn, useService } from "./http.ts";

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
  deps().mailer = { send: () => { asked++; return new Promise(() => {}); } };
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
  deps().mailer = { send: async () => { asked++; throw new TypeError("fetch failed"); } };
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
  deps().mailer = { send: async () => { asked++; throw new TypeError("fetch failed"); } };
  await deliver(creem().setStatus(subscriptionId, "past_due"));
  assert.equal(waiting(), 1);
  for (let hour = 0; hour < 71; hour++) { clock.advance(HOUR); await sendPost(); }
  assert.ok(asked > 5 && asked < 30, `${asked}`);
  assert.equal(waiting(), 1);
  clock.advance(DAY);
  await sendPost();
  assert.equal(waiting(), 0);
});

it("the mail about an ended sandbox that's still the main computer sends nobody to a Mac", () => {
  const { text } = mainComputerHeldMail("linux@example.com", "starter", clock.now());
  assert.doesNotMatch(text, /Mac/);
  assert.match(text, /another of your computers/);
});
