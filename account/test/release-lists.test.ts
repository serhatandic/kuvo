import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ConfigError, parseConfig } from "../src/config.ts";
import { call, clock, humanCheck, mail, MINUTE, minuteJob, overview, setCapacity, signIn, testEnv, useService } from "./http.ts";

useService({ WEBSITE_ORIGINS: "https://kuvo.run,https://www.kuvo.run" });

const KUVO_RUN = "https://www.kuvo.run";

/** The website's form, as kuvo.run's page sends it from the browser. */
const fromWebsite = (body: Record<string, unknown>, ip = "198.51.100.20") =>
  call("POST", "/v1/waitlist", { body, ip, headers: { origin: KUVO_RUN } });

/** Opens the newest confirmation link for `email` and presses its button, as a person would. */
async function confirm(email: string): Promise<string> {
  const link = mail.confirmLinkFor(email);
  const page = await call("GET", `${link.pathname}${link.search}`);
  assert.equal(page.status, 200);
  const pressed = await call("POST", "/v1/waitlist/confirm", {
    rawBody: new URLSearchParams({ token: link.searchParams.get("token")! }).toString(),
    headers: { "content-type": "application/x-www-form-urlencoded" },
  });
  assert.equal(pressed.status, 200, pressed.text);
  return `${page.text}\n${pressed.text}`;
}

describe("release lists", () => {
  it("the getting-ready page's form: a confirmation mail, its link, then the person is on the launch list", async () => {
    const joined = await fromWebsite({ email: "Lea@Example.com", list: "launch", turnstileToken: "t" });
    assert.equal(joined.status, 202, joined.text);
    assert.deepEqual(joined.json, { joined: true, confirmed: false });
    const [sent] = mail.to("lea@example.com");
    assert.equal(sent!.subject, "Confirm you'd like to hear when Kuvo is out");
    assert.deepEqual((await overview()).releaseLists.launch, { confirmed: 0, unconfirmed: 1 });

    const pages = await confirm("lea@example.com");
    assert.match(pages, /Confirm you'd like a mail when Kuvo is out\./);
    assert.match(pages, /you're on the list\. We'll mail you once, when Kuvo is out\./);
    assert.deepEqual((await overview()).releaseLists, {
      launch: { confirmed: 1, unconfirmed: 0 },
      windows: { confirmed: 0, unconfirmed: 0 },
      linux: { confirmed: 0, unconfirmed: 0 },
    });
    // The link works once.
    const token = mail.confirmLinkFor("lea@example.com").searchParams.get("token")!;
    assert.equal((await call("POST", "/v1/waitlist/confirm", { body: { token } })).json.error, "unknown_confirmation");
  });

  it("joining again answers the same, and the mail says the address is on the list already", async () => {
    await fromWebsite({ email: "max@example.com", list: "launch" });
    await confirm("max@example.com");
    clock.advance(11 * MINUTE);
    const again = await fromWebsite({ email: "max@example.com", list: "launch" });
    const stranger = await fromWebsite({ email: "new@example.com", list: "launch" });
    assert.equal(again.status, stranger.status);
    assert.deepEqual(again.json, stranger.json);
    assert.equal(mail.to("max@example.com").at(-1)!.subject, "You're already on the list for Kuvo");
    // Asked again within ten minutes: no more mail.
    await fromWebsite({ email: "max@example.com", list: "launch" });
    assert.equal(mail.to("max@example.com").length, 2);
  });

  it("each list is its own; an address can be on several, and on the sandbox waitlist too", async () => {
    await fromWebsite({ email: "kim@example.com", list: "windows" });
    await confirm("kim@example.com");
    assert.equal(mail.to("kim@example.com")[0]!.subject, "Confirm you'd like to hear when Kuvo for Windows is out");
    await fromWebsite({ email: "kim@example.com", list: "linux" });
    await confirm("kim@example.com");
    await fromWebsite({ email: "kim@example.com", plan: "pro" });
    await confirm("kim@example.com");
    const counts = await overview();
    assert.deepEqual(counts.releaseLists.windows, { confirmed: 1, unconfirmed: 0 });
    assert.deepEqual(counts.releaseLists.linux, { confirmed: 1, unconfirmed: 0 });
    assert.equal(counts.waitlist.waiting, 1);
  });

  it("room opening never mails a release list", async () => {
    await setCapacity(0);
    await fromWebsite({ email: "ivy@example.com", list: "launch" });
    await confirm("ivy@example.com");
    await setCapacity(10);
    assert.equal(mail.to("ivy@example.com").length, 1);
  });

  it("signed in, the app joins at once with the account's email", async () => {
    const token = await signIn("ola@example.com");
    const joined = await call("POST", "/v1/waitlist", { token, body: { list: "linux" } });
    assert.deepEqual(joined.json, { joined: true, confirmed: true });
    assert.deepEqual((await overview()).releaseLists.linux, { confirmed: 1, unconfirmed: 0 });
  });

  it("refused: an unknown list, a list and a plan at once, no human check, too many from one IP", async () => {
    assert.equal((await fromWebsite({ email: "a@example.com", list: "beta" })).json.error, "invalid_request");
    assert.equal((await fromWebsite({ email: "a@example.com", list: "launch", plan: "pro" })).json.error, "invalid_request");
    assert.equal((await fromWebsite({ email: "nope", list: "launch" })).json.error, "invalid_email");

    humanCheck.accepted = new Set(["good"]);
    const refused = await fromWebsite({ email: "b@example.com", list: "launch", turnstileToken: "forged" });
    assert.equal(refused.status, 403);
    assert.equal(refused.json.error, "human_check_failed");
    assert.equal(mail.to("b@example.com").length, 0);
    humanCheck.accepted = null;

    for (let i = 0; i < 10; i++) await fromWebsite({ email: `r${i}@example.com`, list: "launch" }, "192.0.2.77");
    const limited = await fromWebsite({ email: "r9@example.com", list: "launch" }, "192.0.2.77");
    assert.equal(limited.status, 429);
    // The page can read why, and when to try again.
    assert.equal(limited.headers.get("access-control-allow-origin"), KUVO_RUN);
    assert.match(limited.headers.get("access-control-expose-headers") ?? "", /retry-after/);
    assert.ok(Number(limited.headers.get("retry-after")) > 0);
  });

  it("never confirmed: gone after a week", async () => {
    await fromWebsite({ email: "uma@example.com", list: "launch" });
    clock.advance(7 * 24 * 60 * MINUTE + 1);
    await minuteJob();
    assert.deepEqual((await overview()).releaseLists.launch, { confirmed: 0, unconfirmed: 0 });
  });

  it("CORS: kuvo.run's pages may post a join, other sites' pages may not, and no other route answers them", async () => {
    const preflight = (origin: string, path = "/v1/waitlist") =>
      call("OPTIONS", path, { headers: { origin, "access-control-request-method": "POST", "access-control-request-headers": "content-type" } });

    for (const origin of ["https://kuvo.run", "https://www.kuvo.run"]) {
      const asked = await preflight(origin);
      assert.equal(asked.status, 204);
      assert.equal(asked.headers.get("access-control-allow-origin"), origin);
      assert.equal(asked.headers.get("access-control-allow-methods"), "POST");
      assert.equal(asked.headers.get("access-control-allow-headers"), "content-type");
      assert.equal(asked.headers.get("access-control-allow-credentials"), null);
      assert.match(asked.headers.get("vary") ?? "", /Origin/);
    }
    const posted = await fromWebsite({ email: "cy@example.com", list: "launch" });
    assert.equal(posted.headers.get("access-control-allow-origin"), KUVO_RUN);

    // Another site: the browser gets no allowance, so it never sends the join.
    const evil = await preflight("https://evil.example");
    assert.equal(evil.headers.get("access-control-allow-origin"), null);
    assert.equal(evil.headers.get("access-control-allow-methods"), null);
    const evilPost = await call("POST", "/v1/waitlist", { body: { email: "d@example.com", list: "launch" }, headers: { origin: "http://kuvo.run" } });
    assert.equal(evilPost.headers.get("access-control-allow-origin"), null);

    // Only the waitlist route: sign-in and the rest aren't for pages on other origins.
    const signin = await preflight("https://kuvo.run", "/v1/signin/start");
    assert.equal(signin.headers.get("access-control-allow-origin"), null);
    assert.equal(signin.status, 405);
    const confirmPage = await preflight("https://kuvo.run", "/v1/waitlist/confirm");
    assert.equal(confirmPage.headers.get("access-control-allow-origin"), null);
  });
  it("while mail can't be sent, a confirmed address and a new one answer the same, every time", async () => {
    await fromWebsite({ email: "kai@example.com", list: "launch" });
    await confirm("kai@example.com");
    clock.advance(11 * MINUTE);
    mail.failing = true;
    const statuses = async (email: string) => [(await fromWebsite({ email, list: "launch" })).status, (await fromWebsite({ email, list: "launch" })).status];
    assert.deepEqual(await statuses("kai@example.com"), [503, 503]);
    assert.deepEqual(await statuses("neo@example.com"), [503, 503]);
  });

  it("the link's page answers as a page: a used link, or none at all", async () => {
    await fromWebsite({ email: "ria@example.com", list: "linux" });
    await confirm("ria@example.com");
    const token = mail.confirmLinkFor("ria@example.com").searchParams.get("token")!;
    const press = (body: string) => call("POST", "/v1/waitlist/confirm", { rawBody: body, headers: { "content-type": "application/x-www-form-urlencoded" } });
    for (const pressed of [await press(new URLSearchParams({ token }).toString()), await press("")]) {
      assert.match(pressed.headers.get("content-type") ?? "", /text\/html/);
      assert.match(pressed.text, /already been used or has expired/);
    }
  });

  it("joining signed in keeps a link already mailed working", async () => {
    await fromWebsite({ email: "eli@example.com", list: "launch" });
    const token = await signIn("eli@example.com");
    await call("POST", "/v1/waitlist", { token, body: { list: "launch" } });
    assert.match(await confirm("eli@example.com"), /you're on the list/);
  });

  it("WEBSITE_ORIGINS: unset or empty is kuvo.run and www.kuvo.run; anything but an https origin stops the start", () => {
    for (const value of [undefined, ""])
      assert.deepEqual([...parseConfig(testEnv({ WEBSITE_ORIGINS: value })).websiteOrigins], ["https://kuvo.run", "https://www.kuvo.run"]);
    assert.deepEqual([...parseConfig(testEnv({ WEBSITE_ORIGINS: "http://localhost:4321" })).websiteOrigins], ["http://localhost:4321"]);
    for (const bad of ["https://kuvo.run/", "http://kuvo.run", "kuvo.run", "https://kuvo.run/waitlist"])
      assert.throws(() => parseConfig(testEnv({ WEBSITE_ORIGINS: bad })), ConfigError);
  });
});
