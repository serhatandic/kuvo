import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { MailRefused } from "../src/mail.ts";
import { admin, buy, call, clock, creem, endPeriod, db, deps, deliver, hold, humanCheck, mail, MINUTE, minuteJob, overview, post, setCapacity, signIn, useService } from "./http.ts";

useService();

/** Joins from the website's form. */
const join = (email: string, plan: string, ip = "198.51.100.7") => call("POST", "/v1/waitlist", { body: { email, plan }, ip });

/** Who has had a "there's room" mail, in the order sent. */
const roomMails = () => mail.sent.filter((m) => m.subject.startsWith("There's room")).map((m) => m.to);

describe("the waitlist", () => {
  it("the pricing page joins for any size, with a human check and no answer token", async () => {
    humanCheck.accepted = new Set(["passed"]);
    const body = { email: " Any@Example.com ", sandboxes: true, turnstileToken: "passed" };
    const send = (fields: object) => call("POST", "/v1/waitlist", { body: { ...body, ...fields } });
    for (const fields of [{ plan: "pro" }, { list: "launch" }, { sandboxes: false }, { sandboxes: "true" }]) {
      assert.equal((await send(fields)).status, 400);
    }
    assert.equal((await send({ turnstileToken: "wrong" })).json.error, "human_check_failed");
    assert.equal((await overview()).waitlist.waiting, 0);
    const first = await send({});
    assert.equal(first.status, 202);
    assert.deepEqual(first.json, { joined: true });
    assert.deepEqual((await send({ email: "any@example.com" })).json, first.json);
    assert.deepEqual({ ...db().get<object>("SELECT email, plan FROM waitlist") }, { email: "any@example.com", plan: null });
    assert.equal((await overview()).waitlist.waiting, 1);
    assert.deepEqual(mail.sent, []);
  });

  it("only a signed-in choice can fill in a size and it keeps the place in line", async () => {
    await setCapacity(0);
    const email = "first@example.com";
    const token = await signIn(email);
    const any = () => call("POST", "/v1/waitlist", { body: { email, sandboxes: true } });
    assert.equal((await any()).status, 202);
    await join("second@example.com", "pro");
    await join(email, "max");
    const plans = () => db().all<{ plan: string | null }>("SELECT plan FROM waitlist ORDER BY position").map(r => r.plan);
    assert.deepEqual(plans(), [null, "pro"]);
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { sandboxes: true } })).status, 400);
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { plan: "pro" } })).status, 202);
    await any();
    assert.deepEqual(plans(), ["pro", "pro"]);
    await setCapacity(1);
    assert.deepEqual(roomMails(), []);
    await setCapacity(2);
    assert.deepEqual(roomMails(), [email]);
    assert.match(mail.to(email).at(-1)!.subject, /Medium/);
  });

  it("any size gets a general offer when one spot opens, with the usual head start and delivery check", async () => {
    await setCapacity(0);
    const email = "any@example.com";
    await join("large@example.com", "max");
    await call("POST", "/v1/waitlist", { body: { email, sandboxes: true } });
    await join("next@example.com", "starter");
    post.held = true;
    await setCapacity(1);
    assert.equal((await overview()).waitlist.notified, 1);
    await setCapacity(0);
    post.held = false;
    await minuteJob();
    assert.deepEqual(roomMails(), []);
    clock.advance(MINUTE);
    await setCapacity(1);
    await minuteJob();
    assert.deepEqual(roomMails(), [email]);
    const offer = mail.to(email)[0]!;
    assert.equal(offer.subject, "There's room for a Kuvo sandbox");
    assert.match(offer.text, /A Kuvo sandbox is available now/);
    assert.match(offer.html!, /for a Kuvo sandbox/);
    assert.doesNotMatch(offer.text + offer.html, /Small|Medium|Large|undefined|null/);
    clock.advance(60 * MINUTE);
    await minuteJob();
    assert.deepEqual(roomMails(), [email, "next@example.com"]);
  });

  it("a full batch waiting for larger sizes cannot hide the next person who fits", async () => {
    await setCapacity(0);
    db().transaction(() => {
      for (let i = 0; i < 200; i++) {
        db().run("INSERT INTO waitlist(email,plan,created_at) VALUES (?1,'max',1)", `large${i}@example.com`);
      }
    });
    const email = "any@example.com";
    await call("POST", "/v1/waitlist", { body: { email, sandboxes: true } });
    await setCapacity(1);
    assert.deepEqual(roomMails(), [email]);
    assert.equal((await overview()).waitlist.waiting, 200);
  });

  it("waitlist order and notifying the next who fit", async () => {
    assert.equal((await join("ann@example.com", "pro")).status, 202);
    await join("bob@example.com", "max");
    await join("cal@example.com", "starter");
    await join("dot@example.com", "starter");
    // No duplicates: joining again keeps the place.
    await join("Ann@Example.com", "pro");
    assert.deepEqual((await overview()).waitlist, { waiting: 4, notified: 0 });
    assert.deepEqual(roomMails(), []);

    // 3 free units: Ann (2) fits, Bob (4) doesn't and keeps his place, Cal (1) fits; then nothing is left.
    await setCapacity(3);
    assert.deepEqual(roomMails(), ["ann@example.com", "cal@example.com"]);
    assert.equal(mail.to("ann@example.com").find((m) => m.subject.startsWith("There's room"))!.subject, "There's room for a Kuvo Medium sandbox");

    // Capacity rises: the next in order who fit.
    await setCapacity(8);
    assert.deepEqual(roomMails(), ["ann@example.com", "cal@example.com", "bob@example.com", "dot@example.com"]);
    assert.deepEqual((await overview()).waitlist, { waiting: 0, notified: 4 });

    // Nobody is mailed twice for the same wait.
    await setCapacity(9);
    assert.equal(roomMails().length, 4);
  });

  it("units freed by a cancelled hold, an expired hold or an ended sandbox reach the next in line", async () => {
    await setCapacity(2);
    const [ana, ben] = [await signIn("ana@example.com"), await signIn("ben@example.com")];
    const anaHold = await hold(ana, "pro");
    await join("w1@example.com", "starter");
    await join("w2@example.com", "pro");
    await join("w3@example.com", "pro");
    assert.deepEqual(roomMails(), []);

    await call("DELETE", `/v1/holds/${anaHold.json.id}`, { token: ana });
    assert.deepEqual(roomMails(), ["w1@example.com"]);

    const benHold = await hold(ben, "pro");
    assert.equal(benHold.status, 201);
    clock.advance(60 * MINUTE);
    await minuteJob();
    assert.deepEqual(roomMails(), ["w1@example.com", "w2@example.com"]);

    // A sandbox whose plan ends (cancelled, then its period runs out) frees its units too.
    clock.advance(60 * MINUTE);
    const sold = await buy(ana, "pro");
    await deliver(endPeriod(sold.subscriptionId));
    assert.deepEqual(roomMails(), ["w1@example.com", "w2@example.com", "w3@example.com"]);
  });

  it("short reservations ending again and again mail one person for the spot, and the next only an hour later", async () => {
    await setCapacity(1);
    for (const name of ["w1", "w2", "w3"]) await join(`${name}@example.com`, "starter");
    // (There's room as they join: the first in line hears of it, once.)
    await minuteJob();
    assert.deepEqual(roomMails(), ["w1@example.com"]);
    const buyers = [];
    for (let i = 0; i < 5; i++) buyers.push(await signIn(`buyer${i}@example.com`));
    for (const buyer of buyers) {
      assert.equal((await hold(buyer, "starter")).json.reservation.state, "held");
      clock.advance(5 * MINUTE);
      await minuteJob();
      assert.deepEqual(roomMails(), ["w1@example.com"]);
    }
    clock.advance(35 * MINUTE);
    await minuteJob();
    assert.deepEqual(roomMails(), ["w1@example.com", "w2@example.com"]);
    // Room that is news still goes on down the list at once.
    await setCapacity(2);
    assert.deepEqual(roomMails(), ["w1@example.com", "w2@example.com", "w3@example.com"]);
  });

  it("a mail that can't be sent is tried later and later, and holds up nobody else", async () => {
    await join("gone@example.com", "starter");
    let tries = 0;
    const mailer = deps().mailer;
    const send = mailer.send.bind(mailer);
    mailer.send = async (message) => {
      if (message.to !== "gone@example.com") return send(message);
      tries++;
      throw new MailRefused(422, "refused", "Invalid address");
    };
    try {
      await setCapacity(1);
      for (let i = 0; i < 24 * 60; i++) { clock.advance(MINUTE); await minuteJob(); }
      assert.ok(tries >= 5 && tries <= 12, `${tries} tries in a day`);
      await join("next@example.com", "starter");
      await minuteJob();
      assert.deepEqual(roomMails(), ["next@example.com"]);
    } finally {
      mailer.send = send;
    }
  });

  it("no mail while sales are paused; ending the pause lets the list move", async () => {
    await setCapacity(0);
    await join("pia@example.com", "starter");
    const paused = await admin("POST", "/pauses", { reason: "Quiet week" });
    await setCapacity(5);
    assert.deepEqual(roomMails(), []);
    await admin("POST", `/pauses/${paused.json.pauses[0].id}/end`);
    assert.deepEqual(roomMails(), ["pia@example.com"]);
  });

  it("signed in, one click joins with the account's email; leaving takes the entry off", async () => {
    const token = await signIn("quinn@example.com");
    const joined = await call("POST", "/v1/waitlist", { token, body: { plan: "max" } });
    assert.equal(joined.status, 202);
    assert.deepEqual(joined.json, { joined: true });
    assert.equal((await overview()).waitlist.waiting, 1);
    assert.equal((await call("DELETE", "/v1/waitlist", { token })).status, 204);
    assert.equal((await overview()).waitlist.waiting, 0);
  });

  it("joins from one IP are limited to 10 every 15 minutes", async () => {
    for (let i = 0; i < 10; i++) assert.equal((await join(`r${i}@example.com`, "starter", "192.0.2.9")).status, 202);
    assert.equal((await join("r10@example.com", "starter", "192.0.2.9")).json.error, "rate_limited");
    assert.equal((await join("bad", "starter")).json.error, "invalid_email");
    assert.equal((await join("ok@example.com", "huge")).json.error, "invalid_request");
  });

  it("a website join counts at once and mails nothing until there's room", async () => {
    await setCapacity(0);
    const sent = await join("sam@example.com", "starter");
    assert.equal(sent.status, 202);
    assert.deepEqual(sent.json, { joined: true });
    await join("tia@example.com", "starter");
    assert.deepEqual(mail.sent, []);
    assert.deepEqual((await overview()).waitlist, { waiting: 2, notified: 0 });

    await setCapacity(1);
    assert.deepEqual(roomMails(), ["sam@example.com"]);
    // Joining from the website while there's room mails nothing then (so the answer takes as long
    // as for an address already waiting): the entry hears within the minute.
    await setCapacity(3);
    await join("uma@example.com", "starter");
    assert.deepEqual(roomMails(), ["sam@example.com", "tia@example.com"]);
    await minuteJob();
    assert.deepEqual(roomMails(), ["sam@example.com", "tia@example.com", "uma@example.com"]);
  });

  it("the website's form can't put back an entry already mailed, nor change its plan, nor mail it again", async () => {
    await setCapacity(1);
    const token = await signIn("vic@example.com");
    await call("POST", "/v1/waitlist", { token, body: { plan: "starter" } });
    assert.deepEqual(roomMails(), ["vic@example.com"]);
    // The same plan (it fits the room) and another one.
    for (const [i, plan] of ["starter", "pro", "starter"].entries()) await join("vic@example.com", plan, `192.0.2.${50 + i}`);
    await minuteJob();
    assert.deepEqual(roomMails(), ["vic@example.com"]);
    assert.deepEqual({ ...db().get<object>("SELECT plan, notified_at IS NOT NULL AS mailed FROM waitlist WHERE email = 'vic@example.com'") }, { plan: "starter", mailed: 1 });
    // Vic, signed in, can join again for the next room (and, as there's room now, hears at once).
    await call("POST", "/v1/waitlist", { token, body: { plan: "starter" } });
    assert.deepEqual(roomMails(), ["vic@example.com", "vic@example.com"]);
  });

  it("the website's form can't change or reveal an entry: an address on the list already keeps its plan", async () => {
    await setCapacity(0);
    const token = await signIn("xan@example.com");
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { plan: "starter" } })).status, 202);
    const planOf = () => db().get<{ plan: string }>("SELECT plan FROM waitlist WHERE email = 'xan@example.com'")!.plan;

    // Someone else puts Xan's address in the form with another plan: the same answer as for an
    // address never seen, and nothing changes.
    const known = await join("xan@example.com", "max", "192.0.2.30");
    const unknown = await join("yul@example.com", "max", "192.0.2.30");
    assert.equal(known.status, unknown.status);
    assert.deepEqual(known.json, unknown.json);
    assert.equal(planOf(), "starter");
    assert.deepEqual((await overview()).waitlist, { waiting: 2, notified: 0 });
    assert.deepEqual(mail.to("xan@example.com").filter((m) => !m.subject.endsWith("sign-in code")), []);

    // Xan, signed in, can change it, and keeps the place.
    await call("POST", "/v1/waitlist", { token, body: { plan: "max" } });
    assert.equal(planOf(), "max");
    assert.deepEqual(db().all<{ email: string }>("SELECT email FROM waitlist ORDER BY position").map((r) => r.email), ["xan@example.com", "yul@example.com"]);
  });

  it("another site's form can't post a join", async () => {
    // Any site's form can send text/plain without the browser asking first: only a body that says it's JSON is read.
    const body = JSON.stringify({ email: "ola@example.com", plan: "pro" });
    const posted = await call("POST", "/v1/waitlist", { rawBody: body, headers: { "content-type": "text/plain" } });
    assert.equal(posted.status, 400);
    assert.equal(posted.json.error, "invalid_request");
    assert.equal((await overview()).waitlist.waiting, 0);
  });

  it("the website's human check (Turnstile) is verified before a join counts", async () => {
    humanCheck.accepted = new Set(["good-token"]);
    const refused = await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro", turnstileToken: "forged" } });
    assert.equal(refused.status, 403);
    assert.equal(refused.json.error, "human_check_failed");
    assert.equal((await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro" } })).json.error, "human_check_failed");
    assert.equal((await overview()).waitlist.waiting, 0);
    const passed = await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro", turnstileToken: "good-token" } });
    assert.equal(passed.status, 202);
    assert.equal((await overview()).waitlist.waiting, 1);
    // The app's joins are signed in and don't need it.
    const token = await signIn("wes@example.com");
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { plan: "pro" } })).status, 202);
  });
});
