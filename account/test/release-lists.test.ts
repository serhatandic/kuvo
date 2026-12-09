import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ConfigError, parseConfig } from "../src/config.ts";
import { releaseOutMail } from "../src/mail.ts";
import { unsubscribeLink, type ReleaseList } from "../src/release-lists.ts";
import { call, clock, DAY, db, deps, humanCheck, mail, minuteJob, overview, setCapacity, signIn, testEnv, useService } from "./http.ts";

useService({ WEBSITE_ORIGINS: "https://kuvo.run,https://www.kuvo.run" });

const KUVO_RUN = "https://www.kuvo.run";

/** The website's form, as kuvo.run's page sends it from the browser. */
const fromWebsite = (body: Record<string, unknown>, ip = "198.51.100.20") =>
  call("POST", "/v1/waitlist", { body, ip, headers: { origin: KUVO_RUN } });

/** The lists an address is on. */
const listsOf = (email: string) =>
  db().all<{ list: string }>("SELECT list FROM release_lists WHERE email = ?1 ORDER BY list", email).map((r) => r.list);

/** The mail a list gets when its release is out, as it would go to `email`. */
const releaseMail = (email: string, list: ReleaseList) =>
  releaseOutMail(email, list, { website: deps().config.websiteUrl, unsubscribe: unsubscribeLink(deps(), email, list) });

/** A link on this service, as the test calls it (path and query). */
const local = (link: string) => {
  const url = new URL(link);
  return `${url.pathname}${url.search}`;
};

describe("release lists", () => {
  it("the getting-ready page's form: the person is on the launch list at once, and nothing is mailed", async () => {
    const joined = await fromWebsite({ email: "Lea@Example.com", list: "launch", turnstileToken: "t" });
    assert.equal(joined.status, 202, joined.text);
    assert.equal(joined.json.joined, true);
    assert.match(joined.json.answerToken, /^wla_[A-Za-z0-9_-]{43}$/);
    assert.deepEqual(listsOf("lea@example.com"), ["launch"]);
    assert.deepEqual((await overview()).releaseLists, { launch: 1, windows: 0, linux: 0 });
    assert.deepEqual(mail.sent, []);
  });

  it("an address on the list already gets the same answer as a new one, and still no mail", async () => {
    await fromWebsite({ email: "max@example.com", list: "launch" });
    const again = await fromWebsite({ email: "MAX@example.com", list: "launch" });
    const stranger = await fromWebsite({ email: "new@example.com", list: "launch" });
    assert.equal(again.status, stranger.status);
    // Each gets an answer token of its own, alike in shape and length.
    assert.deepEqual(Object.keys(again.json), Object.keys(stranger.json));
    assert.notEqual(again.json.answerToken, stranger.json.answerToken);
    assert.deepEqual(again.headers.get("content-length"), stranger.headers.get("content-length"));
    assert.equal((await overview()).releaseLists.launch, 2);
    assert.deepEqual(mail.sent, []);
  });

  it("each list is its own; an address can be on several, and on the sandbox waitlist too", async () => {
    await fromWebsite({ email: "kim@example.com", list: "windows" });
    await fromWebsite({ email: "kim@example.com", list: "linux" });
    await fromWebsite({ email: "kim@example.com", plan: "pro" });
    assert.deepEqual(listsOf("kim@example.com"), ["linux", "windows"]);
    const counts = await overview();
    assert.deepEqual(counts.releaseLists, { launch: 0, windows: 1, linux: 1 });
    assert.equal(counts.waitlist.waiting, 1);
  });

  it("room opening never mails a release list", async () => {
    await setCapacity(0);
    await fromWebsite({ email: "ivy@example.com", list: "launch" });
    await setCapacity(10);
    assert.equal(mail.to("ivy@example.com").length, 0);
  });

  it("signed in, the app joins at once with the account's email", async () => {
    const token = await signIn("ola@example.com");
    const joined = await call("POST", "/v1/waitlist", { token, body: { list: "linux" } });
    assert.deepEqual(joined.json, { joined: true });
    assert.deepEqual(listsOf("ola@example.com"), ["linux"]);
  });

  it("while mail can't be sent, joining still works", async () => {
    mail.failing = true;
    assert.equal((await fromWebsite({ email: "kai@example.com", list: "launch" })).status, 202);
    assert.deepEqual(listsOf("kai@example.com"), ["launch"]);
  });

  it("refused: an unknown list, a list and a plan at once, no human check, too many from one IP", async () => {
    assert.equal((await fromWebsite({ email: "a@example.com", list: "beta" })).json.error, "invalid_request");
    assert.equal((await fromWebsite({ email: "a@example.com", list: "launch", plan: "pro" })).json.error, "invalid_request");
    assert.equal((await fromWebsite({ email: "nope", list: "launch" })).json.error, "invalid_email");

    humanCheck.accepted = new Set(["good"]);
    const refused = await fromWebsite({ email: "b@example.com", list: "launch", turnstileToken: "forged" });
    assert.equal(refused.status, 403);
    assert.equal(refused.json.error, "human_check_failed");
    assert.deepEqual(listsOf("b@example.com"), []);
    assert.equal((await fromWebsite({ email: "b@example.com", list: "launch", turnstileToken: "good" })).status, 202);
    assert.deepEqual(listsOf("b@example.com"), ["launch"]);
    humanCheck.accepted = null;

    for (let i = 0; i < 10; i++) await fromWebsite({ email: `r${i}@example.com`, list: "launch" }, "192.0.2.77");
    const limited = await fromWebsite({ email: "r10@example.com", list: "launch" }, "192.0.2.77");
    assert.equal(limited.status, 429);
    assert.deepEqual(listsOf("r10@example.com"), []);
    // The page can read why, and when to try again.
    assert.equal(limited.headers.get("access-control-allow-origin"), KUVO_RUN);
    assert.match(limited.headers.get("access-control-expose-headers") ?? "", /retry-after/);
    assert.ok(Number(limited.headers.get("retry-after")) > 0);
  });

  it("a confirmation link mailed before single opt-in opens a page saying the person is on the list", async () => {
    const page = await call("GET", "/v1/waitlist/confirm?token=rlc_x");
    assert.equal(page.status, 200);
    assert.match(page.text, /You're on the list\. There's nothing more to confirm\./);
    assert.match(page.headers.get("content-security-policy") ?? "", /default-src 'none'/);
    // Its old button posted here: nothing to do any more.
    assert.equal((await call("POST", "/v1/waitlist/confirm", { body: { token: "rlc_x" } })).status, 405);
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

    // The questions after a join may be posted from kuvo.run too.
    const answering = await preflight("https://kuvo.run", "/v1/waitlist/answers");
    assert.equal(answering.headers.get("access-control-allow-origin"), "https://kuvo.run");
    assert.equal((await preflight("https://evil.example", "/v1/waitlist/answers")).headers.get("access-control-allow-origin"), null);

    // Only the waitlist's routes: sign-in, unsubscribing and the rest aren't for pages on other origins.
    const signin = await preflight("https://kuvo.run", "/v1/signin/start");
    assert.equal(signin.headers.get("access-control-allow-origin"), null);
    assert.equal(signin.status, 405);
    const unsubscribing = await preflight("https://kuvo.run", "/v1/unsubscribe");
    assert.equal(unsubscribing.headers.get("access-control-allow-origin"), null);
  });

  it("WEBSITE_ORIGINS: unset or empty is kuvo.run and www.kuvo.run; anything but an https origin stops the start", () => {
    for (const value of [undefined, ""])
      assert.deepEqual([...parseConfig(testEnv({ WEBSITE_ORIGINS: value })).websiteOrigins], ["https://kuvo.run", "https://www.kuvo.run"]);
    assert.deepEqual([...parseConfig(testEnv({ WEBSITE_ORIGINS: "http://localhost:4321" })).websiteOrigins], ["http://localhost:4321"]);
    for (const bad of ["https://kuvo.run/", "http://kuvo.run", "kuvo.run", "https://kuvo.run/waitlist"])
      assert.throws(() => parseConfig(testEnv({ WEBSITE_ORIGINS: bad })), ConfigError);
  });

  it("WEBSITE_URL: unset or empty is www.kuvo.run; it must be https", () => {
    for (const value of [undefined, ""]) assert.equal(parseConfig(testEnv({ WEBSITE_URL: value })).websiteUrl.toString(), "https://www.kuvo.run/");
    assert.equal(parseConfig(testEnv({ WEBSITE_URL: "http://localhost:4321" })).websiteUrl.toString(), "http://localhost:4321/");
    for (const bad of ["http://kuvo.run", "kuvo.run"]) assert.throws(() => parseConfig(testEnv({ WEBSITE_URL: bad })), ConfigError);
  });
});

describe("the mail when a release is out, and unsubscribing", () => {
  it("one mail per list: what's out, where to get it, and an unsubscribe link and headers", () => {
    const subjects: Record<ReleaseList, [string, string]> = {
      launch: ["Kuvo is out", "https://www.kuvo.run/download/"],
      windows: ["Kuvo for Windows is out", "https://www.kuvo.run/download/windows/"],
      linux: ["Kuvo for Linux is out", "https://www.kuvo.run/download/linux/"],
    };
    for (const [list, [subject, download]] of Object.entries(subjects) as [ReleaseList, [string, string]][]) {
      const sent = releaseMail("lea@example.com", list);
      const link = unsubscribeLink(deps(), "lea@example.com", list);
      assert.equal(sent.to, "lea@example.com");
      assert.equal(sent.subject, subject);
      assert.ok(sent.text.startsWith(`${subject}.\n`));
      assert.ok(sent.text.includes(`\n${download}\n`));
      assert.ok(sent.text.endsWith(`\n${link}`));
      assert.ok(sent.html!.includes(`href="${download}"`));
      assert.ok(sent.html!.includes(`href="${link}"`));
      assert.deepEqual(sent.headers, { "List-Unsubscribe": `<${link}>`, "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" });
      // The link is on this service; it holds the address (base64url), signed.
      assert.ok(link.startsWith("http://localhost:8791/v1/unsubscribe?token="));
    }
  });

  it("opening the link takes the address off that list only, and lands on the website's page", async () => {
    await fromWebsite({ email: "una@example.com", list: "launch" });
    await fromWebsite({ email: "una@example.com", list: "windows" });
    await fromWebsite({ email: "other@example.com", list: "launch" });
    const link = local(unsubscribeLink(deps(), "una@example.com", "launch"));

    const opened = await call("GET", link);
    assert.equal(opened.status, 303);
    assert.equal(opened.headers.get("location"), "https://www.kuvo.run/unsubscribed/");
    assert.equal(opened.headers.get("referrer-policy"), "no-referrer");
    assert.deepEqual(listsOf("una@example.com"), ["windows"]);
    assert.deepEqual(listsOf("other@example.com"), ["launch"]);
    // Opened again (or by a mail scanner): the same, nothing else changes.
    assert.equal((await call("GET", link)).status, 303);
    assert.deepEqual(listsOf("una@example.com"), ["windows"]);
  });

  it("the mail app's own button: RFC 8058's one-click POST to the List-Unsubscribe link", async () => {
    await fromWebsite({ email: "ben@example.com", list: "linux" });
    const header = releaseMail("ben@example.com", "linux").headers!["List-Unsubscribe"]!;
    const posted = await call("POST", local(header.slice(1, -1)), {
      rawBody: "List-Unsubscribe=One-Click",
      headers: { "content-type": "application/x-www-form-urlencoded" },
    });
    assert.equal(posted.status, 200, posted.text);
    assert.deepEqual(posted.json, { unsubscribed: true });
    assert.deepEqual(listsOf("ben@example.com"), []);
    // Some send it as multipart: the token in the link is what counts.
    await fromWebsite({ email: "ben@example.com", list: "linux" });
    const form = new FormData();
    form.set("List-Unsubscribe", "One-Click");
    const multipart = new Response(form);
    const posted2 = await call("POST", local(header.slice(1, -1)), {
      rawBody: await multipart.text(),
      headers: { "content-type": multipart.headers.get("content-type")! },
    });
    assert.equal(posted2.status, 200);
    assert.deepEqual(listsOf("ben@example.com"), []);
  });

  it("a link that isn't ours takes nobody off: altered, for another address or list, or missing", async () => {
    await fromWebsite({ email: "eve@example.com", list: "launch" });
    await fromWebsite({ email: "eva@example.com", list: "launch" });
    const token = new URL(unsubscribeLink(deps(), "eva@example.com", "launch")).searchParams.get("token")!;
    const [, signature] = token.split(".");
    const forged = (named: string) => `${Buffer.from(named).toString("base64url")}.${signature}`;
    for (const bad of [forged("launch:eve@example.com"), forged("windows:eva@example.com"), `${token}x`, `${token}.x`, "", "launch"]) {
      const opened = await call("GET", `/v1/unsubscribe?token=${encodeURIComponent(bad)}`);
      assert.equal(opened.status, 404, bad);
      assert.match(opened.headers.get("content-type") ?? "", /text\/html/);
      assert.match(opened.text, /doesn't work/);
      assert.match(opened.headers.get("content-security-policy") ?? "", /default-src 'none'.*frame-ancestors 'none'/);
      assert.equal((await call("POST", `/v1/unsubscribe?token=${encodeURIComponent(bad)}`)).status, 404);
    }
    assert.deepEqual(listsOf("eve@example.com"), ["launch"]);
    assert.deepEqual(listsOf("eva@example.com"), ["launch"]);
  });

  it("an address with characters a URL would change: its link still works", async () => {
    const odd = "o'neil+kuvo@example.com";
    await fromWebsite({ email: odd, list: "launch" });
    assert.deepEqual(listsOf(odd), ["launch"]);
    assert.equal((await call("GET", local(unsubscribeLink(deps(), odd, "launch")))).status, 303);
    assert.deepEqual(listsOf(odd), []);
  });
});

describe("the two questions after joining: which system, and sandboxes too", () => {
  /** The page's answers, sent with the join's token. */
  const answer = (body: Record<string, unknown>, ip = "198.51.100.20") =>
    call("POST", "/v1/waitlist/answers", { body, ip, headers: { origin: KUVO_RUN } });

  const answersOf = (email: string) =>
    db().get<{ system: string | null; sandboxes: number }>("SELECT system, sandboxes FROM waitlist_answers WHERE email = ?1", email);

  const join = async (email: string, list = "launch") => (await fromWebsite({ email, list })).json.answerToken as string;

  it("a new sign-up's token saves its system and sandbox interest, each changeable, and the overview counts them", async () => {
    const token = await join("ada@example.com");
    const saved = await answer({ answerToken: token, system: "windows" });
    assert.equal(saved.status, 202, saved.text);
    assert.deepEqual(saved.json, { saved: true });
    assert.equal(saved.headers.get("access-control-allow-origin"), KUVO_RUN);
    assert.deepEqual({ ...answersOf("ada@example.com") }, { system: "windows", sandboxes: 0 });

    await answer({ answerToken: token, sandboxes: true });
    await answer({ answerToken: token, system: "linux" });
    assert.deepEqual({ ...answersOf("ada@example.com") }, { system: "linux", sandboxes: 1 });
    // Taken back: a second click on the same choice.
    await answer({ answerToken: token, system: null, sandboxes: false });
    assert.deepEqual({ ...answersOf("ada@example.com") }, { system: null, sandboxes: 0 });

    await answer({ answerToken: token, system: "mac", sandboxes: true });
    const other = await join("bo@example.com");
    await answer({ answerToken: other, system: "mac" });
    assert.deepEqual((await overview()).waitlistAnswers, { system: { mac: 2, windows: 0, linux: 0 }, sandboxes: 1 });
    // Answering is never on a mailing list of its own, and nothing is mailed.
    assert.deepEqual(listsOf("ada@example.com"), ["launch"]);
    assert.deepEqual(mail.sent, []);
  });

  it("a join with an address on the list already gets a token that saves nothing, with the same answers", async () => {
    const first = await join("cal@example.com");
    await answer({ answerToken: first, system: "mac" });
    // Someone else joins with that address: their token looks the same and is answered the same.
    const again = await join("CAL@example.com");
    const saved = await answer({ answerToken: again, system: "linux", sandboxes: true });
    assert.equal(saved.status, 202);
    assert.deepEqual(saved.json, { saved: true });
    assert.deepEqual({ ...answersOf("cal@example.com") }, { system: "mac", sandboxes: 0 });
    // The first token still works.
    await answer({ answerToken: first, sandboxes: true });
    assert.deepEqual({ ...answersOf("cal@example.com") }, { system: "mac", sandboxes: 1 });
  });

  it("only launch-list joins keep a token; a made-up one saves nothing either", async () => {
    const windows = await join("dee@example.com", "windows");
    assert.match(windows, /^wla_/);
    assert.equal((await answer({ answerToken: windows, system: "windows" })).status, 202);
    assert.equal(answersOf("dee@example.com"), undefined);
    assert.equal((await answer({ answerToken: "wla_made-up", system: "mac" })).status, 202);
    assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM waitlist_answers WHERE system IS NOT NULL")?.n, 0);
  });

  it("a token runs out after a day, and the minute job clears it; the answers stay", async () => {
    const token = await join("eli@example.com");
    await answer({ answerToken: token, system: "linux" });
    clock.advance(DAY);
    await answer({ answerToken: token, system: "mac" });
    assert.equal(answersOf("eli@example.com")?.system, "linux");
    await minuteJob();
    assert.deepEqual(
      { ...db().get<Record<string, unknown>>("SELECT system, token_hash, token_expires_at FROM waitlist_answers WHERE email = ?1", "eli@example.com") },
      { system: "linux", token_hash: null, token_expires_at: null },
    );
  });

  it("unsubscribing from the launch list takes the answers too; another list's doesn't", async () => {
    const token = await join("fay@example.com");
    await fromWebsite({ email: "fay@example.com", list: "linux" });
    await answer({ answerToken: token, system: "linux", sandboxes: true });
    await call("GET", local(unsubscribeLink(deps(), "fay@example.com", "linux")));
    assert.equal(answersOf("fay@example.com")?.system, "linux");
    await call("GET", local(unsubscribeLink(deps(), "fay@example.com", "launch")));
    assert.equal(answersOf("fay@example.com"), undefined);
  });

  it("refused: no token, an unknown system, sandboxes that isn't true or false, nothing to save, too many from one IP", async () => {
    const token = await join("gus@example.com");
    for (const body of [{ system: "mac" }, { answerToken: token, system: "bsd" }, { answerToken: token, sandboxes: "yes" }, { answerToken: token }]) {
      const refused = await answer(body);
      assert.equal(refused.status, 400, JSON.stringify(body));
      assert.equal(refused.json.error, "invalid_request");
    }
    assert.deepEqual({ ...answersOf("gus@example.com") }, { system: null, sandboxes: 0 });

    for (let i = 0; i < 30; i++) await answer({ answerToken: token, sandboxes: i % 2 === 0 }, "192.0.2.88");
    const limited = await answer({ answerToken: token, system: "mac" }, "192.0.2.88");
    assert.equal(limited.status, 429);
    assert.equal(answersOf("gus@example.com")?.system, null);
  });
});
