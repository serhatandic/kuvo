import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { admin, buy, call, clock, creem, deliver, hold, humanCheck, mail, MINUTE, minuteJob, overview, setCapacity, signIn, useService } from "./http.ts";

useService();

/** Joins from the website: the form, then the link in the confirmation mail, as a person would. */
async function join(email: string, plan: string, ip = "198.51.100.7") {
  const joined = await call("POST", "/v1/waitlist", { body: { email, plan }, ip });
  if (joined.status === 202 && !joined.json.confirmed && mail.to(email.trim().toLowerCase()).some((m) => m.subject.startsWith("Confirm"))) {
    await confirm(email.trim().toLowerCase());
  }
  return joined;
}

/** Opens the newest confirmation link for `email` and presses its button. */
async function confirm(email: string) {
  const link = mail.confirmLinkFor(email);
  const page = await call("GET", `${link.pathname}${link.search}`);
  assert.equal(page.status, 200);
  assert.match(page.text, /<form method="post" action="\/v1\/waitlist\/confirm">/);
  const token = link.searchParams.get("token")!;
  const pressed = await call("POST", "/v1/waitlist/confirm", {
    rawBody: new URLSearchParams({ token }).toString(),
    headers: { "content-type": "application/x-www-form-urlencoded" },
  });
  assert.equal(pressed.status, 200, pressed.text);
  assert.match(pressed.text, /you're on the list/);
}

/** Who has had a "there's room" mail, in the order sent. */
const roomMails = () => mail.sent.filter((m) => m.subject.startsWith("There's room")).map((m) => m.to);

describe("the waitlist", () => {
  it("waitlist order and notifying the next who fit", async () => {
    assert.equal((await join("ann@example.com", "pro")).status, 202);
    await join("bob@example.com", "max");
    await join("cal@example.com", "starter");
    await join("dot@example.com", "starter");
    // No duplicates: joining again changes the plan and keeps the place.
    await join("Ann@Example.com", "pro");
    assert.deepEqual((await overview()).waitlist, { waiting: 4, unconfirmed: 0, notified: 0 });
    assert.deepEqual(roomMails(), []);

    // 3 free units: Ann (2) fits, Bob (4) doesn't and keeps his place, Cal (1) fits; then nothing is left.
    await setCapacity(3);
    assert.deepEqual(roomMails(), ["ann@example.com", "cal@example.com"]);
    assert.equal(mail.to("ann@example.com").find((m) => m.subject.startsWith("There's room"))!.subject, "There's room for a Kuvo Pro sandbox");

    // Capacity rises: the next in order who fit.
    await setCapacity(8);
    assert.deepEqual(roomMails(), ["ann@example.com", "cal@example.com", "bob@example.com", "dot@example.com"]);
    assert.deepEqual((await overview()).waitlist, { waiting: 0, unconfirmed: 0, notified: 4 });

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
    await deliver(creem().setStatus(sold.subscriptionId, "canceled"));
    assert.deepEqual(roomMails(), ["w1@example.com", "w2@example.com", "w3@example.com"]);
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
    assert.deepEqual(joined.json, { joined: true, confirmed: true });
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

  it("the waitlist notifies only confirmed entries", async () => {
    await setCapacity(0);
    const sent = await call("POST", "/v1/waitlist", { body: { email: "sam@example.com", plan: "starter" } });
    assert.deepEqual(sent.json, { joined: true, confirmed: false });
    await join("tia@example.com", "starter");
    // Asking again within ten minutes doesn't mail another link.
    await call("POST", "/v1/waitlist", { body: { email: "sam@example.com", plan: "starter" } });
    assert.equal(mail.to("sam@example.com").length, 1);
    assert.deepEqual((await overview()).waitlist, { waiting: 1, unconfirmed: 1, notified: 0 });

    await setCapacity(5);
    assert.deepEqual(roomMails(), ["tia@example.com"]);

    // Sam confirms later, and hears at once since there's room.
    await confirm("sam@example.com");
    assert.deepEqual(roomMails(), ["tia@example.com", "sam@example.com"]);
    // A link works once; a made-up one doesn't work at all.
    const token = mail.confirmLinkFor("sam@example.com").searchParams.get("token")!;
    assert.equal((await call("POST", "/v1/waitlist/confirm", { body: { token } })).json.error, "unknown_confirmation");
    assert.equal((await call("POST", "/v1/waitlist/confirm", { body: { token: "wlc_made_up" } })).status, 404);

    // Never confirmed: gone after a week.
    await call("POST", "/v1/waitlist", { body: { email: "uma@example.com", plan: "max" } });
    clock.advance(7 * 24 * 60 * MINUTE + 1);
    await minuteJob();
    assert.equal((await overview()).waitlist.unconfirmed, 0);
  });

  it("the website's human check (Turnstile) is verified before a join counts", async () => {
    humanCheck.accepted = new Set(["good-token"]);
    const refused = await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro", turnstileToken: "forged" } });
    assert.equal(refused.status, 403);
    assert.equal(refused.json.error, "human_check_failed");
    assert.equal((await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro" } })).json.error, "human_check_failed");
    assert.equal(mail.to("vic@example.com").length, 0);
    const passed = await call("POST", "/v1/waitlist", { body: { email: "vic@example.com", plan: "pro", turnstileToken: "good-token" } });
    assert.equal(passed.status, 202);
    assert.equal(mail.to("vic@example.com").length, 1);
    // The app's joins are signed in and don't need it.
    const token = await signIn("wes@example.com");
    assert.equal((await call("POST", "/v1/waitlist", { token, body: { plan: "pro" } })).status, 202);
  });
});
