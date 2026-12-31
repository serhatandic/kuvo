// The "Kuvo is out" email, from the owner's page to the inbox: real service and mail clients.
// Only the Resend stand-in remembers idempotency keys.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";
import { createService } from "../src/app.ts";
import { backup } from "../src/backup.ts";
import { ConfigError, parseConfig } from "../src/config.ts";
import { Db } from "../src/db.ts";
import { ResendMailer } from "../src/mail.ts";
import { joinReleaseList, unsubscribeLink, type ReleaseList } from "../src/release-lists.ts";
import { atPace, releaseMailState, sendNext } from "../src/release-mail.ts";
import { SesMailer } from "../src/ses.ts";
import { FakeResend, type Outcome } from "./fake-resend.ts";
import { FakeSes, sesSettings } from "./fake-ses.ts";
import { call, clock, dataFolder, DAY, db, deps, HOUR, mail, MINUTE, minuteJob, restart, startSignIn, START, testEnv, useService } from "./http.ts";

const OWNER = "owner@example.test";
const ORIGIN = "http://localhost:8791";
const settings = { OWNER_EMAIL: OWNER, TURNSTILE_SECRET: "test", TURNSTILE_SITE_KEY: "site", MAILER: "resend", RESEND_API_KEY: "test" };
const roomy = { RELEASE_MAIL_PER_DAY: "1000", RELEASE_MAIL_PER_MONTH: "10000" };

let resend: FakeResend;
beforeEach(async () => {
  resend = new FakeResend(clock);
  await resend.start();
});
afterEach(() => resend.stop());

const post = (path: string, fields: Record<string, string>, cookie = "", origin = ORIGIN) =>
  call("POST", path, { headers: { "content-type": "application/x-www-form-urlencoded", origin, cookie }, rawBody: new URLSearchParams(fields).toString() });
const field = (text: string, name: string) => {
  const found = text.match(new RegExp(`name="${name}" value="([^"]+)"`));
  assert.ok(found, `no ${name} in ${text}`);
  return found[1]!;
};

/** The owner, signed in to the panel in the browser; from then on mail goes to the stand-in. */
async function owner(ses?: FakeSes) {
  let cookie = "", csrf = "", since = 0;
  const signIn = async () => {
    deps().mailer = mail;
    const asked = await post("/v1/signin/web", { email: OWNER, "cf-turnstile-response": "human" });
    const signed = await post("/v1/signin/web", { challenge: field(asked.text, "challenge"), code: mail.codeFor(OWNER) });
    cookie = signed.headers.get("set-cookie")!.split(";")[0]!;
    deps().mailer = ses ? new SesMailer(deps().config.ses!, deps().config.mailFrom, ses.origin)
      : new ResendMailer("test", deps().config.mailFrom, resend.endpoint);
    since = clock.now();
    csrf = field((await call("GET", "/admin/release", { headers: { cookie } })).text, "csrf");
  };
  await signIn();
  // The panel's session ends after 12 hours.
  const still = async () => { if (clock.now() - since > 11 * HOUR) await signIn(); };
  const page = async (query = "") => { await still(); return call("GET", `/admin/release${query}`, { headers: { cookie } }); };
  const press = async (what: string, more: Record<string, string> = {}) => { await still(); return post("/admin/release", { csrf, do: what, ...more }, cookie); };
  /** The confirm step's own form, as its page shows it. */
  const confirm = async () => ({ until: field((await page("?page=send")).text, "until") });
  /** The whole way: test, confirm, send. */
  const send = async () => {
    assert.equal((await press("test")).status, 303);
    resend.inbox = [];
    resend.asked = [];
    if (ses) {
      assert.deepEqual(ses.inbox, [OWNER, OWNER, OWNER]);
      ses.inbox = [];
      ses.asked = [];
    }
    assert.equal((await press("send", await confirm())).status, 303);
  };
  return { cookie, csrf, page, press, confirm, send };
}

const join_ = (email: string, ...lists: ReleaseList[]) => {
  for (const list of lists.length ? lists : ["launch" as const]) joinReleaseList(deps(), email, list);
  clock.advance(1);
};
const people = (n: number) => Array.from({ length: n }, (_, i) => `p${i}@example.com`);
const state = () => releaseMailState(deps());
const inbox = () => resend.inbox.map((m) => m.to);
const asks = (email: string) => resend.asked.filter((a) => a.to === email);

/** The server's timer, `n` times, a second apart. */
async function turns(n: number): Promise<void> {
  for (let i = 0; i < n; i++) {
    await sendNext(deps());
    clock.advance(1000);
  }
}
/** Lets time go by, a turn every `step`, until it's all done or `limit` has passed. */
async function untilSent(limit = 2 * DAY, step = MINUTE): Promise<void> {
  for (const end = clock.now() + limit; state().phase === "sending" && clock.now() < end; clock.advance(step)) await sendNext(deps());
}

const unsubscribe = (email: string, list: ReleaseList) => {
  const link = new URL(unsubscribeLink(deps(), email, list));
  return call("GET", link.pathname + link.search);
};

describe("the release email: the owner starts it", () => {
  useService({ ...settings, ...roomy });

  it("nothing goes out by itself: not with time, the minute job or a restart, and not from a page opened", async () => {
    const { page } = await owner();
    people(3).forEach((p) => join_(p));
    await page();
    await page("?page=send");
    await turns(3);
    clock.advance(DAY);
    await minuteJob();
    await restart();
    await turns(3);
    assert.deepEqual(resend.asked, []);
    assert.match((await page()).text, /3 people are waiting for this email/);
  });

  it("only the signed-in owner's own form does anything", async () => {
    const { cookie, csrf, press, confirm } = await owner();
    join_("ada@example.com");
    for (const what of ["test", "send", "pause", "go-on", "retry"]) {
      assert.equal((await post("/admin/release", { csrf, do: what })).status, 404, "no session");
      assert.equal((await post("/admin/release", { csrf: "0".repeat(64), do: what }, cookie)).status, 404, "another form");
      assert.equal((await post("/admin/release", { csrf, do: what }, cookie, "https://evil.example")).status, 404, "another site");
    }
    assert.equal((await press("everything")).status, 404);
    assert.equal((await call("GET", "/admin/release")).status, 404);
    assert.deepEqual(resend.asked, []);
    // The confirm step isn't there before the test, and a made-up press is refused.
    await assert.rejects(confirm());
    assert.equal((await press("send", { until: String(clock.now()) })).status, 409);
    await turns(2);
    assert.deepEqual(resend.asked, []);
  });

  it("the test is the exact three emails, to the owner alone; a changed email needs a new test", async () => {
    const { page, press, confirm } = await owner();
    join_("ada@example.com", "windows");
    join_(OWNER, "windows");
    assert.equal((await press("test")).status, 303);
    assert.deepEqual(resend.inbox.map((m) => [m.to, m.subject]), [[OWNER, "Kuvo is out"], [OWNER, "Kuvo for Windows is out"], [OWNER, "Kuvo for Linux is out"]]);
    assert.match((await page()).text, new RegExp(`Test sent to ${OWNER} at 2026-12-01 09:00 UTC`));
    const tested = resend.inbox[1];

    deps().config.websiteUrl = new URL("https://new.kuvo.run");
    assert.match((await page()).text, /The email changed after your last test/);
    assert.equal((await press("send", { until: String(clock.now()) })).status, 409);
    deps().config.websiteUrl = new URL("https://www.kuvo.run");

    // The real one, to the owner as someone on the list, is the tested one to the letter.
    await press("send", await confirm());
    await untilSent();
    assert.deepEqual(resend.inbox.filter((m) => m.to === OWNER).at(-1), tested);
    assert.equal(resend.inbox.at(-2)!.to, "ada@example.com");
  });

  it("an update that changes the email halfway pauses it until the new one is tested", async () => {
    const { page, press, send } = await owner();
    people(3).forEach((p) => join_(p));
    await send();
    await turns(1);
    deps().config.mailFrom = "Kuvo <hello@mail.kuvo.run>";
    await restart();
    await turns(3);
    assert.deepEqual(inbox(), ["p0@example.com"]);
    assert.match((await page()).text, /Paused.*The email changed after your last test/s);
    assert.doesNotMatch((await page()).text, /value="go-on"/);
    assert.equal((await press("go-on")).status, 409);
    deps().mailer = new ResendMailer("test", deps().config.mailFrom, resend.endpoint);
    assert.equal((await press("test")).status, 303);
    await turns(2);
    assert.deepEqual(inbox().slice(1), [OWNER, OWNER, OWNER]);
    assert.equal((await press("go-on")).status, 303);
    await untilSent();
    assert.deepEqual(inbox().slice(4), ["p1@example.com", "p2@example.com"]);
  });

  it("a test Resend refuses says why, without an address, and opens nothing", async () => {
    const { page, press } = await owner();
    join_("ada@example.com");
    resend.outcome = () => ({ status: 403, name: "validation_error", message: `The <b> domain of ${OWNER} is not verified` });
    const refused = await press("test");
    assert.equal(refused.status, 409);
    assert.match(refused.text, /The test didn’t all go out\. Resend answered: 403 validation_error: The &lt;b&gt; domain of \(an address\) is not verified/);
    assert.doesNotMatch((await page()).text, /page=send/);
  });

  it("one email each, with the download page that fits, also for someone on two or three lists", async () => {
    const { page, press, confirm } = await owner();
    join_("all@example.com", "launch", "windows", "linux");
    join_("two@example.com", "windows", "linux");
    join_("win@example.com", "windows");
    join_("lin@example.com", "linux");
    join_("new@example.com", "launch");
    await press("test");
    resend.inbox = [];
    const asked = (await page("?page=send")).text;
    assert.match(asked, /Send the release email to 5 people now\?/);
    assert.match(asked, /It can’t be taken back/);
    assert.match(asked, /Yes, send to 5 people/);
    await press("send", await confirm());
    await untilSent();
    const got = Object.fromEntries(resend.inbox.map((m) => [m.to, [m.subject, m.text.match(/https:\S+\/download\/\S*/)![0]]]));
    assert.equal(resend.inbox.length, 5);
    assert.deepEqual(got, {
      "all@example.com": ["Kuvo is out", "https://www.kuvo.run/download/"],
      "two@example.com": ["Kuvo is out", "https://www.kuvo.run/download/"],
      "win@example.com": ["Kuvo for Windows is out", "https://www.kuvo.run/download/windows/"],
      "lin@example.com": ["Kuvo for Linux is out", "https://www.kuvo.run/download/linux/"],
      "new@example.com": ["Kuvo is out", "https://www.kuvo.run/download/"],
    });
    for (const m of resend.inbox) assert.match(m.headers["List-Unsubscribe"]!, /\/v1\/unsubscribe\?token=/);
    assert.match((await page()).text, /Sent to 5 people/);
  });

  it("who signs up after the number was shown waits for another press, which reaches only them", async () => {
    const { page, press, confirm } = await owner();
    join_("first@example.com", "windows");
    await press("test");
    resend.inbox = [];
    const shown = await confirm();
    join_("between@example.com");
    await press("send", shown);
    join_("after@example.com");
    await untilSent();
    assert.deepEqual(inbox(), ["first@example.com"]);
    // Someone who had it and joins another list isn't counted again.
    join_("first@example.com", "launch");
    clock.advance(2 * DAY);
    await turns(3);
    assert.deepEqual(inbox(), ["first@example.com"]);
    assert.match((await page()).text, /2 people signed up since/);

    // The page from the first time does nothing any more.
    assert.equal((await press("send", shown)).status, 409);
    await press("send", await confirm());
    await untilSent();
    assert.deepEqual(inbox(), ["first@example.com", "between@example.com", "after@example.com"]);
  });

  it("a second press, two tabs and a double click send nobody a second one", async () => {
    const { page, press, confirm } = await owner();
    people(4).forEach((p) => join_(p));
    await press("test");
    resend.inbox = [];
    const [one, two] = [await confirm(), await confirm()];
    const pressed = await Promise.all([press("send", one), press("send", two), press("send", one)]);
    assert.deepEqual(pressed.map((p) => p.status).sort(), [303, 409, 409]);
    await turns(2);
    assert.equal((await press("send", two)).status, 409);
    assert.equal((await press("test")).status, 409);
    await untilSent();
    assert.equal((await press("send", two)).status, 409);
    await turns(3);
    assert.deepEqual(inbox(), people(4));
    assert.match((await page()).text, /Sent to 4 people/);
  });

  it("two turns at once, as two servers would take them, never ask for one person twice", async () => {
    const { send } = await owner();
    people(6).forEach((p) => join_(p));
    await send();
    await Promise.all([sendNext(deps()), sendNext(deps()), sendNext(deps())]);
    assert.deepEqual(resend.asked.map((a) => a.to).sort(), people(3));
    await untilSent();
    assert.deepEqual(inbox().sort(), people(6));
    assert.equal(resend.asked.length, 6);
  });

  it("pause stops it, also over a restart, and it goes on where it stopped", async () => {
    const { page, press, send } = await owner();
    people(5).forEach((p) => join_(p));
    await send();
    await turns(2);
    const running = await page();
    assert.match(running.text, /Sending/);
    assert.match(running.text, /<dt>Sent<\/dt><dd>2<\/dd>.*<dt>Left<\/dt><dd>3<\/dd>.*<dt>Failed<\/dt><dd>0<\/dd>/);
    assert.equal(running.headers.get("refresh"), "15");
    assert.equal((await press("pause")).status, 303);
    await restart();
    clock.advance(DAY);
    await turns(3);
    assert.equal(resend.inbox.length, 2);
    const paused = await page();
    assert.match(paused.text, /Paused/);
    assert.equal(paused.headers.get("refresh"), null);
    // A press from a tab left on the confirm step doesn't start it again.
    assert.equal((await press("send", { until: String(clock.now()) })).status, 409);
    assert.equal((await press("go-on")).status, 303);
    await restart();
    await untilSent();
    assert.deepEqual(inbox(), people(5));
  });

  it("who unsubscribes while it runs gets nothing, whichever list their link names", async () => {
    const { send } = await owner();
    people(3).forEach((p) => join_(p));
    join_("both@example.com", "launch", "windows");
    await send();
    await turns(1);
    await unsubscribe("p1@example.com", "launch");
    await unsubscribe("both@example.com", "launch");
    await untilSent();
    assert.deepEqual(inbox(), ["p0@example.com", "p2@example.com"]);
    // Unsubscribed after it came: the count stays and the address is gone everywhere.
    await unsubscribe("p0@example.com", "launch");
    assert.equal(state().sent, 2);
    assert.equal(JSON.stringify([db().all("SELECT * FROM release_mail"), db().all("SELECT * FROM release_lists")]).includes("p0@"), false);
  });

  it("the page never shows anyone's address but the owner's", async () => {
    const { page, send } = await owner();
    people(2).forEach((p) => join_(p));
    resend.outcome = (to) => to === "p0@example.com" ? { status: 422, name: "validation_error", message: "Invalid `to`: p0@example.com" } : "ok";
    const before = (await page()).text;
    resend.outcome = () => "ok";
    await send();
    resend.outcome = (to) => to === "p0@example.com" ? { status: 422, name: "validation_error", message: "Invalid `to`: p0@example.com" } : "ok";
    await untilSent();
    assert.doesNotMatch(before + (await page()).text, /@example\.com/);
  });
});

describe("the release email: crashes and lost answers", () => {
  const env = { ...settings, ...roomy };
  useService(env);

  /** Sends the next one in a process of its own that's killed at `dies`. */
  async function crash(dies: string, ses?: FakeSes): Promise<void> {
    const config = testEnv({ CREEM_MODE: "live", ...env, ...(ses ? sesSettings : {}) });
    const child = spawn(process.execPath, ["--experimental-strip-types", "--disable-warning=ExperimentalWarning", join(import.meta.dirname, "release-mail-crash.ts"),
      dataFolder(), ses?.origin ?? resend.endpoint, String(clock.now()), dies, JSON.stringify(config)], { stdio: ["ignore", "ignore", "inherit"] });
    if (dies === "before Resend's answer arrives") resend.delivered = () => { child.kill("SIGKILL"); };
    const signal = await new Promise((resolve) => child.on("exit", (_, by) => resolve(by)));
    resend.delivered = () => {};
    assert.equal(signal, "SIGKILL");
  }

  for (const [dies, arrived] of [
    ["before the sender is asked", 0],
    ["before Resend's answer arrives", 1],
    ["before the answer is noted", 1],
    ["after it's noted", 1],
  ] as const) {
    it(`killed ${dies}: everyone gets exactly one`, async () => {
      const { send } = await owner();
      people(3).forEach((p) => join_(p));
      await send();
      await crash(dies);
      assert.equal(resend.inbox.length, arrived);
      await restart();
      await untilSent();
      assert.deepEqual(inbox().sort(), people(3));
      assert.deepEqual([state().sent, state().unconfirmed], [3, 0]);
    });

    it(`killed ${dies} and off for two days: nobody gets two, and who may have none is counted`, async () => {
      const { page, send } = await owner();
      people(3).forEach((p) => join_(p));
      await send();
      await crash(dies);
      clock.advance(2 * DAY);
      await restart();
      await untilSent();
      const noted = dies === "after it's noted";
      assert.equal(inbox().filter((to) => to === "p0@example.com").length, arrived);
      assert.deepEqual(inbox().slice(-2), ["p1@example.com", "p2@example.com"]);
      assert.deepEqual([state().sent, state().unconfirmed], noted ? [3, 0] : [2, 1]);
      if (!noted) assert.match((await page()).text, /The mail service didn’t confirm 1 person\. The email may have arrived, so it isn’t sent again\./);
      // Not even the owner can have it sent again.
      assert.equal(state().canRetry, 0);
    });
  }

  it("a crash after SES accepted the mail cannot deliver it again, even on Resend", async t => {
    const ses = new FakeSes();
    await ses.start();
    t.after(() => ses.stop());
    const { send } = await owner();
    people(3).forEach(p => join_(p));
    await send();
    await turns(1);
    await crash("before the answer is noted", ses);
    assert.deepEqual(ses.inbox, ["p1@example.com"]);
    await restart();
    await untilSent();
    assert.deepEqual(inbox(), ["p0@example.com", "p2@example.com"]);
    assert.deepEqual([state().sent, state().unconfirmed, state().canRetry], [2, 1, 0]);
  });

  it("a lost Resend answer stays unconfirmed when SES takes over, even inside the key window", async t => {
    const ses = new FakeSes();
    await ses.start();
    t.after(() => ses.stop());
    const { send, page } = await owner();
    people(3).forEach(p => join_(p));
    await send();
    resend.usage = { day: 999, month: 9999 };
    await turns(1);
    resend.outcome = () => "answer-lost";
    await turns(1);
    assert.deepEqual(inbox(), people(2));
    deps().config = parseConfig(testEnv({ ...settings, ...sesSettings, CREEM_MODE: deps().config.creem.mode }));
    deps().mailer = new SesMailer(deps().config.ses!, deps().config.mailFrom, ses.origin);
    await restart();
    assert.deepEqual(state().used, { day: 2, month: 2 }, "Resend's quota is irrelevant to SES");
    await untilSent();
    assert.deepEqual(ses.inbox, ["p2@example.com"]);
    assert.deepEqual([state().sent, state().unconfirmed, state().canRetry], [2, 1, 0]);
    assert.doesNotMatch((await page()).text, /Resend/);
  });

  it("an answer lost on the way back: asked again with the same key, and only one arrives", async () => {
    const { send } = await owner();
    people(3).forEach((p) => join_(p));
    await send();
    let lost = 3;
    resend.outcome = (to) => to === "p1@example.com" && lost-- > 0 ? "answer-lost" : "ok";
    await untilSent();
    assert.deepEqual(inbox().sort(), people(3));
    assert.equal(asks("p1@example.com").length, 4);
    assert.equal(state().sent, 3);
  });

  it("the email changed by an update between asking and asking again: Resend refuses it, and nobody gets two", async () => {
    const { press, send } = await owner();
    join_("p0@example.com");
    await send();
    resend.outcome = () => "answer-lost";
    await turns(1);
    resend.outcome = () => "ok";
    deps().config.websiteUrl = new URL("https://new.kuvo.run");
    clock.advance(5 * MINUTE);
    await turns(1);
    await press("test");
    await press("go-on");
    await untilSent();
    assert.deepEqual(inbox().filter((to) => to !== OWNER), ["p0@example.com"]);
    assert.deepEqual([state().phase, state().sent, state().unconfirmed], ["sent", 0, 1]);
  });

  it("unsubscribed from the email whose answer was lost: never asked for again", async () => {
    const { send } = await owner();
    join_("p0@example.com", "launch", "linux");
    await send();
    resend.outcome = () => "answer-lost";
    await turns(1);
    await unsubscribe("p0@example.com", "launch");
    await untilSent();
    assert.equal(asks("p0@example.com").length, 1);
    assert.equal(db().all("SELECT * FROM release_mail").length, 0);
  });

  it("a backup taken while it runs comes back paused, and says why", async () => {
    const { send } = await owner();
    people(3).forEach((p) => join_(p));
    await send();
    await turns(1);
    const folder = mkdtempSync(join(tmpdir(), "kuvo-account-release-"));
    try {
      // Stands in for age: the copy is what matters here.
      const age = join(folder, "age");
      writeFileSync(age, '#!/bin/sh\ncp "$5" "$4"\n');
      chmodSync(age, 0o755);
      const copy = new Db(backup({ dataDir: dataFolder(), backupDir: folder, recipients: ["age1test"], keep: 1, ageBin: age }));
      try {
        const service = await createService({ ...deps(), db: copy });
        await service.releaseMail();
        assert.equal(resend.asked.length, 1);
        const restored = releaseMailState({ ...deps(), db: copy });
        assert.equal(restored.phase, "paused");
        assert.match(restored.note!, /restored from a backup/);
        // One taken after it was done warns before those who signed up since are sent it.
        await untilSent();
        join_("late@example.com");
        const later = new Db(backup({ dataDir: dataFolder(), backupDir: folder, recipients: ["age1test"], keep: 2, ageBin: age, now: new Date(1) }));
        try {
          const done = releaseMailState({ ...deps(), db: later });
          assert.deepEqual([done.phase, done.nextTotal], ["sent", 1]);
          assert.match(done.note!, /restored from a backup/);
        } finally { later.close(); }
      } finally { copy.close(); }
    } finally { rmSync(folder, { recursive: true, force: true }); }
    // The live one isn't touched.
    assert.deepEqual([state().phase, state().note], ["sent", null]);
  });
});

describe("the release email through Amazon SES", () => {
  useService({ ...settings, ...sesSettings, SIGNIN_BACKUP_MAILER: "resend" });
  let ses: FakeSes;
  beforeEach(async () => {
    ses = new FakeSes();
    await ses.start();
  });
  afterEach(() => ses.stop());

  for (const outcome of ["answer-lost", "missing-id", { status: 500 }, { status: 408 }] as const) {
    it(`no second attempt after ${typeof outcome === "string" ? outcome : outcome.status}, even after a restart and a manual retry`, async () => {
      const { page, press, send } = await owner(ses);
      people(2).forEach(p => join_(p));
      await send();
      ses.next = outcome;
      await turns(1);
      assert.equal(state().unconfirmed, 1);
      await restart();
      clock.advance(MINUTE);
      ses.next = { status: 400, type: "MessageRejected:http://example.test", body: { message: "Invalid content" } };
      await turns(2);
      assert.deepEqual([state().phase, state().canRetry, state().refused, state().unconfirmed], ["sent", 1, 1, 1]);
      const panel = (await page()).text;
      assert.match(panel, /The email may have arrived/);
      assert.doesNotMatch(panel, /Resend/);
      assert.equal((await press("retry")).status, 303);
      await turns(2);
      assert.deepEqual(ses.asked.map(m => m.Destination.ToAddresses[0]), ["p0@example.com", "p1@example.com", "p1@example.com"]);
      assert.deepEqual([state().sent, state().unconfirmed, state().canRetry], [1, 1, 0]);
    });
  }

  it("while SES is answering, the panel counts that person as left", async () => {
    const { send } = await owner(ses);
    join_("first@example.test");
    await send();
    const sending = sendNext(deps());
    const during = state();
    await sending;
    assert.deepEqual([during.left, during.unconfirmed], [1, 0]);
    assert.deepEqual([state().left, state().unconfirmed, state().sent], [0, 0, 1]);
  });

  it("an explicitly invalid recipient doesn't strand the rest of the list", async () => {
    const { send } = await owner(ses);
    people(2).forEach(p => join_(p));
    await send();
    ses.next = { status: 400, type: "BadRequestException", body: { message: "Invalid recipient address" } };
    await turns(1);
    await turns(2);
    assert.deepEqual(ses.inbox, ["p1@example.com"]);
    assert.deepEqual([state().sent, state().refused, state().canRetry], [1, 1, 1]);
  });

  it("account errors wait without losing a person or counting a send", async () => {
    const { page, send } = await owner(ses);
    deps().signinBackup = new ResendMailer("test", deps().config.mailFrom, resend.endpoint);
    join_("first@example.test");
    await send();
    for (const [status, type] of [[400, "SendingPausedException"], [403, "SignatureDoesNotMatch"],
      [400, "AccountSuspendedException"], [429, "TooManyRequestsException"], [400, "NewError"]] as const) {
      ses.next = { status, type, body: { message: "secret@example.test EXAMPLE private text" } };
      await turns(1);
      assert.equal(resend.asked.length, 0, "release mail never uses the sign-in backup");
      assert.deepEqual([state().used.day, state().refused, state().unconfirmed, state().left], [0, 0, 0, 1]);
      const panel = (await page()).text;
      assert.match(panel, /Waiting to go on.*Amazon SES/s);
      assert.doesNotMatch(panel, /secret@example.test|EXAMPLE|private text|Resend/);
      clock.at = state().waiting!.until;
    }
    await restart();
    await turns(2);
    assert.deepEqual(ses.inbox, ["first@example.test"]);
    assert.equal(state().sent, 1);
  });

  it("the daily cap follows the last 24 hours across midnight and includes unclear sends", async () => {
    const { send, page } = await owner(ses);
    deps().config.releaseMail.perDay = 1;
    people(2).forEach(p => join_(p));
    await send();
    const began = clock.now();
    ses.next = "answer-lost";
    await turns(1);
    clock.at = START - START % DAY + DAY;
    await turns(1);
    assert.equal(state().waiting!.until, began + DAY);
    assert.match((await page()).text, /Last 24 hours.*1 of 1/s);
    assert.deepEqual(ses.inbox, people(1));
    clock.at = began + DAY;
    await turns(2);
    assert.deepEqual(ses.inbox, people(2));
  });
});

describe("the release email: refusals", () => {
  useService({ ...settings, ...roomy });
  const bad = { status: 422, name: "validation_error", message: "Invalid `to` field" };

  it("an address Resend refuses for good is asked for once; the owner can have it tried again", async () => {
    const { page, press, send } = await owner();
    people(3).forEach((p) => join_(p));
    await send();
    resend.outcome = (to) => to === "p1@example.com" ? bad : "ok";
    await untilSent();
    clock.advance(2 * DAY);
    await turns(5);
    assert.equal(asks("p1@example.com").length, 1);
    assert.deepEqual(inbox(), ["p0@example.com", "p2@example.com"]);
    const text = (await page()).text;
    assert.match(text, /1 failed/);
    assert.match(text, /The mail service refused 1 person\. Nothing was sent to them\./);

    resend.outcome = () => "ok";
    assert.equal((await press("retry")).status, 303);
    await untilSent();
    assert.deepEqual(inbox(), ["p0@example.com", "p2@example.com", "p1@example.com"]);
    assert.equal(state().refused, 0);
    assert.equal((await press("retry")).status, 409);
  });

  it("refused after an ask whose answer was lost: it may have arrived, so it can't be sent again", async () => {
    const { press, send } = await owner();
    join_("p0@example.com");
    await send();
    resend.outcome = () => "answer-lost";
    await turns(1);
    resend.outcome = () => bad;
    await untilSent();
    assert.deepEqual([state().refused, state().unconfirmed, state().canRetry], [0, 1, 0]);
    resend.outcome = () => "ok";
    clock.advance(2 * DAY);
    assert.equal((await press("retry")).status, 409);
    await turns(3);
    assert.deepEqual(inbox(), ["p0@example.com"]);
  });

  it("three refused in a row stop it until the owner has looked", async () => {
    const { page, press, send } = await owner();
    people(6).forEach((p) => join_(p));
    await send();
    resend.outcome = () => bad;
    await turns(10);
    assert.equal(resend.asked.length, 3);
    assert.match((await page()).text, /Paused.*3 failed in a row, so it may not be the addresses\. Resend answered: 422 validation_error: Invalid `to` field/s);
    resend.outcome = () => "ok";
    await press("retry");
    await press("go-on");
    await untilSent();
    assert.deepEqual(inbox().sort(), people(6));
  });

  for (const status of [401, 403]) it(`the key or the domain refused (${status}) stops it at once and costs nobody their email`, async () => {
    const { page, press, send } = await owner();
    people(3).forEach((p) => join_(p));
    await send();
    resend.outcome = () => ({ status, name: "validation_error", message: "The kuvo.run domain is not verified" });
    await turns(5);
    assert.equal(resend.asked.length, 1);
    assert.match((await page()).text, /Paused.*domain is not verified/s);
    assert.deepEqual([state().left, state().refused], [3, 0]);
    resend.outcome = () => "ok";
    await press("go-on");
    await untilSent();
    assert.deepEqual(inbox(), people(3));
  });

  for (const outcome of [{ status: 503, name: "service_unavailable" }, "request-lost"] as Outcome[]) {
    it(`Resend down (${typeof outcome === "string" ? outcome : outcome.status}): tried again with a growing wait, and everyone gets one once it's back`, async () => {
      const { page, send } = await owner();
      people(4).forEach((p) => join_(p));
      await send();
      const began = clock.now();
      resend.outcome = () => outcome;
      for (; clock.now() < began + 3 * HOUR; clock.advance(MINUTE)) await sendNext(deps());
      const times = resend.asked.map((a) => (a.at - began) / MINUTE);
      const gaps = times.slice(1).map((t, i) => t - times[i]!);
      assert.deepEqual(gaps.slice(0, 5), [1, 5, 15, 30, 30]);
      assert.ok(gaps.every((gap) => gap <= 30));
      assert.match((await page()).text, /Waiting to go on.*Goes on by itself at 2026-12-01 1\d:\d\d UTC/s);
      resend.outcome = () => "ok";
      await untilSent();
      assert.deepEqual(inbox().sort(), people(4));
      assert.equal(state().sent, 4);
    });
  }

  it("one address that never gets a clear answer holds up nobody, and is given up before Resend forgets its key", async () => {
    const { send } = await owner();
    people(5).forEach((p) => join_(p));
    await send();
    resend.outcome = (to) => to === "p0@example.com" ? { status: 500, name: "application_error" } : "ok";
    for (const end = clock.now() + HOUR; clock.now() < end; clock.advance(MINUTE)) await sendNext(deps());
    assert.equal(state().sent, 4);
    await untilSent();
    assert.deepEqual([state().phase, state().unconfirmed], ["sent", 1]);
    const tried = asks("p0@example.com");
    assert.ok(tried.at(-1)!.at - tried[0]!.at < 23 * HOUR);
    assert.ok(tried.length < 40);
  });
});

describe("the release email: Resend's limits", () => {
  useService(settings);

  it("by default 50 a day, 1,500 in 31 days: it waits for midnight UTC, and sign-in codes go out meanwhile", async () => {
    const { page, press, confirm } = await owner();
    people(120).forEach((p) => join_(p));
    await press("test");
    resend.inbox = [];
    assert.match((await page("?page=send")).text, /takes about 2 days/);
    await press("send", await confirm());
    await turns(80);
    assert.equal(resend.inbox.length, 50);
    const waiting = (await page()).text;
    assert.match(waiting, /Waiting to go on/);
    assert.match(waiting, /Goes on by itself at 2026-12-02 00:00 UTC/);
    assert.match(waiting, /50 of 50/);
    // Pausing and going on doesn't get round it.
    await press("pause");
    await press("go-on");
    await turns(3);
    assert.equal(resend.inbox.length, 50);
    assert.equal((await startSignIn("buyer@example.com")).status, 202);
    assert.match(resend.inbox.at(-1)!.subject, /sign-in code/);
    clock.at = START - (START % DAY) + DAY;
    await turns(80);
    assert.equal(resend.inbox.filter((m) => m.subject === "Kuvo is out").length, 100);
  });

  it("Resend's own count, with sign-in codes and all else in it, stops it earlier", async () => {
    const { page, send } = await owner();
    people(60).forEach((p) => join_(p));
    resend.usage = { day: 10, month: 200 };
    await send();
    await turns(1);
    assert.match((await page()).text, /10 of 50.*200 of 1,500/s);
    resend.usage = { day: 50, month: 240 };
    await turns(5);
    assert.equal(resend.inbox.length, 2);
    // The month: one a day finds out whether it's over.
    clock.advance(DAY);
    resend.usage = { month: 1500 };
    await turns(5);
    assert.equal(resend.inbox.length, 3);
    assert.match((await page()).text, /The last 31 days are at 1,500 emails, and this stops at 1,500/);
    clock.advance(DAY);
    resend.usage = { month: 4 };
    await turns(5);
    assert.equal(resend.inbox.length, 8);
  });

  it("the month's limit counts 31 days back, also those who unsubscribed since", async () => {
    deps().config.releaseMail = { perMinute: 60, perDay: 3, perMonth: 5 };
    const { page, send } = await owner();
    people(12).forEach((p) => join_(p));
    await send();
    await turns(5);
    await unsubscribe("p0@example.com", "launch");
    await turns(2);
    assert.equal(resend.inbox.length, 3);
    clock.advance(DAY);
    await turns(5);
    assert.equal(resend.inbox.length, 5);
    assert.match((await page()).text, /Goes on by itself at 2027-01-01 09:00 UTC/);
    clock.advance(29 * DAY);
    await turns(5);
    assert.equal(resend.inbox.length, 5);
    clock.advance(2 * DAY);
    await turns(5);
    assert.equal(resend.inbox.length, 8);
  });

  it("an ask without an answer is made again although the day is full: it's in the count already", async () => {
    deps().config.releaseMail = { perMinute: 60, perDay: 1, perMonth: 100 };
    const { send } = await owner();
    people(2).forEach((p) => join_(p));
    await send();
    resend.outcome = () => "answer-lost";
    await turns(1);
    resend.outcome = () => "ok";
    clock.advance(5 * MINUTE);
    await turns(3);
    assert.deepEqual([state().sent, state().left, resend.inbox.length], [1, 1, 1]);
  });

  for (const [name, status, until, why] of [
    ["daily_quota_exceeded", 429, "2026-12-02 00:00", "Resend’s limit for the day is reached"],
    ["monthly_quota_exceeded", 429, "2026-12-02 00:00", "Resend’s limit for the month is reached"],
    ["rate_limit_exceeded", 429, "2026-12-01 09:10", "Resend asked for a slower pace"],
  ] as const) it(`${name}: waits as long as it takes, and nobody is given up`, async () => {
    const { page, send } = await owner();
    people(2).forEach((p) => join_(p));
    await send();
    resend.outcome = () => ({ status, name, retryAfter: name === "rate_limit_exceeded" ? 600 : undefined });
    await turns(30);
    assert.equal(resend.asked.length, 1);
    const text = (await page()).text;
    assert.ok(text.includes(why), text);
    assert.ok(text.includes(`Goes on by itself at ${until} UTC`), text);
    resend.outcome = () => "ok";
    clock.advance(2 * DAY);
    await untilSent();
    assert.deepEqual(inbox(), people(2));
  });

  it("the pace is a setting that never takes more than half of Resend's 10 a second", () => {
    assert.deepEqual(parseConfig(testEnv()).releaseMail, { perMinute: 60, perDay: 50, perMonth: 1500 });
    assert.deepEqual(parseConfig(testEnv({ RELEASE_MAIL_PER_MINUTE: "300", RELEASE_MAIL_PER_DAY: "9000", RELEASE_MAIL_PER_MONTH: "20000" })).releaseMail,
      { perMinute: 300, perDay: 9000, perMonth: 20000 });
    for (const [name, value] of [["RELEASE_MAIL_PER_MINUTE", "301"], ["RELEASE_MAIL_PER_MINUTE", "0"], ["RELEASE_MAIL_PER_DAY", "0"], ["RELEASE_MAIL_PER_MONTH", "x"]])
      assert.throws(() => parseConfig(testEnv({ [name!]: value })), ConfigError);
  });

  it("the timer sends one at a time at the set pace, never two at once, and outlives a failure", async (t) => {
    t.mock.timers.enable({ apis: ["setInterval"] });
    t.mock.method(console, "error", () => {});
    let started = 0;
    let finish = () => {};
    const stop = atPace(120, () => { started++; return new Promise((resolve, reject) => { finish = started === 1 ? () => reject(new Error("no")) : resolve; }); });
    const settle = () => new Promise((resolve) => setImmediate(resolve));
    t.mock.timers.tick(499);
    assert.equal(started, 0);
    t.mock.timers.tick(1);
    assert.equal(started, 1);
    t.mock.timers.tick(5000);
    assert.equal(started, 1);
    finish();
    await settle();
    t.mock.timers.tick(500);
    assert.equal(started, 2);
    finish();
    await settle();
    stop();
    t.mock.timers.tick(5000);
    assert.equal(started, 2);
  });
});

describe("the release lists after the email", () => {
  useService({ ...settings, ...roomy });

  it("a year after it was first sent every address is deleted, and what came with it; only the counts stay", async () => {
    const { send } = await owner();
    people(3).forEach((p) => join_(p));
    db().run("INSERT INTO waitlist_answers (email, system, created_at) VALUES ('p0@example.com', 'mac', 1)");
    await send();
    await untilSent();
    join_("late@example.com");
    const everything = () => JSON.stringify(["release_lists", "release_mail", "waitlist_answers"].map((table) => db().all(`SELECT * FROM ${table}`)));
    clock.at = state().startedAt! + 365 * DAY - 1;
    await minuteJob();
    assert.match(everything(), /p0@example.com/);
    clock.advance(1);
    await minuteJob();
    assert.doesNotMatch(everything(), /@/);
    assert.equal(state().sent, 3);
  });

  it("before it was ever sent nothing is deleted, however long it takes", async () => {
    join_("p0@example.com");
    clock.advance(800 * DAY);
    await minuteJob();
    assert.equal(db().all("SELECT * FROM release_lists").length, 1);
  });
});
