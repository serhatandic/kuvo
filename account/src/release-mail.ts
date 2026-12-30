// The "Kuvo is out" email: one to each person on the release lists, however many they're on. The
// owner starts it from the panel, after a test to their own address; the server's timer then sends
// one at a time until nobody's left, also after a restart.
//
// Before asking a sender that can't deduplicate, commit 'unconfirmed' to disk. A crash, even one
// followed by a switch back to Resend, must never make that address eligible for another send.
// Only Resend leaves an open ask (asked_at with no outcome). Only it can safely replay one.

import { DAY, HOUR, MINUTE } from "./clock.ts";
import { randomId, sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { MailRefused, releaseOutMail, type Mail, type MailUse } from "./mail.ts";
import { RELEASE_LISTS, unsubscribeLink, type ReleaseList } from "./release-lists.ts";

/** How long one ask may take before another may be made: longer than the mailer's own timeout. */
const ASKING_MS = MINUTE;
/** Minutes until an address is asked for again, and until anything is sent again, after failures in a row. */
const ADDRESS_WAITS = [2, 10, 30, 60];
const RUN_WAITS = [1, 5, 15, 30];
/** This many refused in a row is hardly the addresses: it stops until the owner has looked. */
const REFUSED_IN_A_ROW = 3;

interface Run {
  tested: string | null;
  tested_at: number | null;
  until_at: number | null;
  started_at: number | null;
  finished_at: number | null;
  paused: number;
  note: string | null;
  wait_until: number;
  failures: number;
  used_day: number | null;
  used_month: number | null;
  used_at: number | null;
}

function readRun(deps: Deps): Run {
  return deps.db.get<Run>("SELECT * FROM release_run WHERE id = 1")!;
}

/** Started, and somebody may still be left. */
function underWay(run: Run): boolean {
  return run.until_at !== null && run.finished_at === null;
}

/**
 * Everyone who signed up before ?1 and still gets the email, with the one they get: their list's, or
 * Kuvo's own (its page has every system) for someone on several. What the launch list's people
 * answered isn't used: the privacy page says it's only to learn which systems matter.
 */
const PEOPLE = `SELECT l.email, CASE COUNT(*) WHEN 1 THEN MIN(l.list) ELSE 'launch' END AS version,
    MIN(l.created_at) AS since, m.asked_at, COALESCE(m.next_at, 0) AS next_at, COALESCE(m.tries, 0) AS tries
  FROM release_lists l LEFT JOIN release_mail m ON m.email = l.email
  WHERE l.created_at < ?1 AND m.outcome IS NULL GROUP BY l.email`;

interface Person {
  email: string;
  version: ReleaseList;
  asked_at: number | null;
  tries: number;
}

function mailTo(deps: Deps, email: string, version: ReleaseList): Mail {
  return releaseOutMail(email, version, { website: deps.config.websiteUrl, unsubscribe: unsubscribeLink(deps, email, version) });
}

// What the owner does.

const VERSIONS = Object.keys(RELEASE_LISTS) as ReleaseList[];

function testMails(deps: Deps): Mail[] {
  return VERSIONS.map((version) => mailTo(deps, deps.config.ownerEmail ?? "", version));
}

/** Names exactly what the test showed, so an email that an update or a setting changed needs a new test. */
function digest(deps: Deps, mails = testMails(deps)): string {
  return sha256Hex(JSON.stringify([deps.config.mailFrom, mails]));
}

/** Sends the owner every version, as people will get it. Null once they're on their way, or what went wrong. */
export async function sendTest(deps: Deps): Promise<string | null> {
  if (!deps.config.ownerEmail) return "OWNER_EMAIL isn’t set.";
  const run = readRun(deps);
  if (underWay(run) && !run.paused) return "The email is already being sent.";
  const mails = testMails(deps);
  try {
    for (const mail of mails) noteUse(deps, await deps.mailer.send({ ...mail, idempotencyKey: randomId("release-test") }));
  } catch (error) {
    return `The test didn’t all go out. ${said(error)}`;
  }
  deps.db.run("UPDATE release_run SET tested = ?1, tested_at = ?2", digest(deps, mails), deps.clock.now());
  return null;
}

/**
 * Starts sending to everyone who signed up before `until`, the moment the number the owner agreed to
 * was counted, and hasn't had it. False, and nothing changes, if it's under way already, if this
 * email wasn't tested, or if nobody is left.
 */
export function startSending(deps: Deps, until: number): boolean {
  return deps.db.transaction(() => {
    const run = readRun(deps);
    const now = deps.clock.now();
    if (underWay(run) || run.tested !== digest(deps)) return false;
    if (!Number.isSafeInteger(until) || until > now || until <= (run.until_at ?? 0)) return false;
    if (!deps.db.get(`${PEOPLE} LIMIT 1`, until)) return false;
    deps.db.run(
      `UPDATE release_run SET until_at = ?1, started_at = COALESCE(started_at, ?2), finished_at = NULL,
       paused = 0, note = NULL, wait_until = 0, failures = 0`, until, now);
    return true;
  });
}

export function pauseSending(deps: Deps): boolean {
  return deps.db.run("UPDATE release_run SET paused = 1, note = NULL WHERE until_at IS NOT NULL AND finished_at IS NULL AND paused = 0") > 0;
}

export function goOnSending(deps: Deps): boolean {
  if (readRun(deps).tested !== digest(deps)) return false;
  return deps.db.run("UPDATE release_run SET paused = 0, note = NULL, wait_until = 0, failures = 0 WHERE finished_at IS NULL AND paused = 1") > 0;
}

/** Asks again only for confirmed refusals. */
export function retryRefused(deps: Deps): boolean {
  return deps.db.transaction(() => {
    const again = deps.db.run("UPDATE release_mail SET outcome = NULL, next_at = 0 WHERE outcome = 'refused' AND email IN (SELECT email FROM release_lists)");
    if (again) deps.db.run("UPDATE release_run SET finished_at = NULL, failures = 0");
    return again > 0;
  });
}

// Sending.

// The timer permits one send at a time. While waiting for its answer, show the durable
// 'unconfirmed' claim as still in progress. A restart deliberately forgets this distinction.
const awaitingConfirmation = new WeakSet<Deps>();

/** Sends the next one, if it's started and nothing says to wait. */
export async function sendNext(deps: Deps): Promise<void> {
  const { db } = deps;
  const run = readRun(deps);
  const now = deps.clock.now();
  if (!underWay(run) || run.paused || run.wait_until > now || awaitingConfirmation.has(deps)) return;
  if (run.tested !== digest(deps)) {
    db.run("UPDATE release_run SET paused = 1, note = NULL");
    return;
  }
  // Leave an hour's margin. With no key memory, close all open asks, even after a clock change.
  const retryWindow = Math.max(0, deps.mailer.keyLifetimeMs - HOUR);
  db.run(`UPDATE release_mail SET outcome = 'unconfirmed'
          WHERE outcome IS NULL AND asked_at IS NOT NULL AND (?1 = 0 OR asked_at <= ?2)`, retryWindow, now - retryWindow);

  // Replay safe asks first, then send in the order people signed up.
  const person = db.get<Person>(`SELECT * FROM (${PEOPLE}) WHERE next_at <= ?2 ORDER BY asked_at IS NULL, since, email LIMIT 1`, run.until_at, now);
  if (!person) {
    db.run(`UPDATE release_run SET finished_at = ?2, note = NULL WHERE NOT EXISTS (${PEOPLE})`, run.until_at, now);
    return;
  }
  // One asked for already is in the count.
  if (person.asked_at === null && limitReached(deps, run)) return;
  const mail = mailTo(deps, person.email, person.version);
  const pending = retryWindow ? null : "unconfirmed";
  const asking = db.runSynced(
    `INSERT INTO release_mail (email, asked_at, next_at, tries, outcome) VALUES (?1, ?2, ?3, 1, ?4)
     ON CONFLICT (email) DO UPDATE SET asked_at = COALESCE(asked_at, excluded.asked_at),
       next_at = excluded.next_at, tries = tries + 1, outcome = excluded.outcome
     WHERE outcome IS NULL AND next_at <= ?2 AND (asked_at IS NULL OR excluded.outcome IS NULL)`,
    person.email, now, now + ASKING_MS, pending);
  if (!asking) return;

  let use: MailUse | void;
  if (pending) awaitingConfirmation.add(deps);
  try {
    use = await deps.mailer.send({ ...mail, idempotencyKey: `kuvo-is-out-${sha256Hex(person.email)}` });
  } catch (error) {
    noteFailure(deps, person, pending, error);
    return;
  } finally {
    awaitingConfirmation.delete(deps);
  }
  db.transaction(() => {
    db.run("UPDATE release_mail SET outcome = 'sent', sent_at = ?2 WHERE email = ?1 AND outcome IS ?3", person.email, deps.clock.now(), pending);
    db.run("UPDATE release_run SET failures = 0, wait_until = 0, note = CASE paused WHEN 1 THEN note END");
    noteUse(deps, use);
  });
}

function noteFailure(deps: Deps, person: Person, pending: "unconfirmed" | null, error: unknown): void {
  const { db } = deps;
  const now = deps.clock.now();
  const failures = readRun(deps).failures + 1;
  const wait = (until: number, note: string) =>
    db.run("UPDATE release_run SET failures = ?1, wait_until = ?2, note = CASE paused WHEN 1 THEN note ELSE ?3 END", failures, until, note);
  const stop = (note: string) => db.run("UPDATE release_run SET paused = 1, note = ?1", note);
  // A refusal now doesn't rule out an earlier delivery.
  const refuse = () => person.asked_at === null
    ? db.run("UPDATE release_mail SET outcome = 'refused', asked_at = NULL WHERE email = ?1 AND outcome IS ?2", person.email, pending)
    : db.run("UPDATE release_mail SET outcome = 'unconfirmed' WHERE email = ?1 AND outcome IS NULL", person.email);
  // Nothing was sent now; an earlier ask may still have been, so its time stays.
  const notAsked = () => {
    if (person.asked_at === null) db.run("DELETE FROM release_mail WHERE email = ?1 AND outcome IS ?2", person.email, pending);
    else db.run("UPDATE release_mail SET next_at = 0 WHERE email = ?1 AND outcome IS NULL", person.email);
  };

  db.transaction(() => {
    const refusal = error instanceof MailRefused ? error : null;
    if (refusal?.kind === "key_reused") {
      // The key was used for this address, with an email that has changed since: it may well have arrived.
      db.run("UPDATE release_mail SET outcome = 'unconfirmed' WHERE email = ?1 AND outcome IS NULL", person.email);
    } else if (!refusal || refusal.kind === "unclear") {
      if (pending === null) db.run("UPDATE release_mail SET next_at = ?2 WHERE email = ?1 AND outcome IS NULL", person.email, now + step(ADDRESS_WAITS, person.tries + 1));
      wait(now + step(RUN_WAITS, failures), said(error));
    } else if (refusal.kind === "retry" || refusal.kind === "quota") {
      notAsked();
      const until = refusal.kind === "quota" ? tomorrow(now) : now + Math.max(refusal.retryAfterSeconds * 1000, step(RUN_WAITS, failures));
      wait(until, refusal.detail);
    } else if (refusal.kind === "pause") {
      // The key, the sending domain or the account: the same for everyone.
      notAsked();
      stop(refusal.detail);
    } else {
      refuse();
      if (failures < REFUSED_IN_A_ROW) db.run("UPDATE release_run SET failures = ?1", failures);
      else stop(`${REFUSED_IN_A_ROW} failed in a row, so it may not be the addresses. ${said(error)}`);
    }
  });
}

function step(minutes: number[], failures: number): number {
  return minutes[Math.min(failures, minutes.length) - 1]! * MINUTE;
}

function said(error: unknown): string {
  return error instanceof MailRefused ? error.detail : "The mail service didn’t answer.";
}

// The limits.

function today(now: number): number {
  return now - (now % DAY);
}

function tomorrow(now: number): number {
  return today(now) + DAY;
}

function noteUse(deps: Deps, use: MailUse | void): void {
  if (use) deps.db.run("UPDATE release_run SET used_day = ?1, used_month = ?2, used_at = ?3", use.day, use.month, deps.clock.now());
}

/** Always count our release mail across switches. Only Resend reports account usage. */
function usage(deps: Deps, run: Run): { day: number; month: number } {
  const now = deps.clock.now();
  const ours = (since: number) => deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM release_mail WHERE COALESCE(sent_at, asked_at) >= ?1", since)!.n;
  const rolling = deps.config.mailer === "ses";
  const fresh = !rolling && run.used_at !== null && run.used_at >= today(now);
  return {
    day: Math.max(ours(rolling ? now - DAY + 1 : today(now)), (fresh && run.used_day) || 0),
    month: Math.max(ours(now - 31 * DAY + 1), (fresh && run.used_month) || 0),
  };
}

/** Which limit is used up, and when it may have room again. */
function limitReached(deps: Deps, run: Run): { why: string; until: number } | null {
  const { perDay, perMonth } = deps.config.releaseMail;
  const { day, month } = usage(deps, run);
  const count = (n: number) => n.toLocaleString("en-US");
  const rolling = deps.config.mailer === "ses";
  const next = tomorrow(deps.clock.now());
  // The oldest email that has to fall out of the window before another can go.
  const opens = (limit: number, window: number) => {
    const oldest = deps.db.get<{ at: number }>("SELECT COALESCE(sent_at, asked_at) AS at FROM release_mail WHERE at IS NOT NULL ORDER BY at DESC LIMIT 1 OFFSET ?1", limit - 1);
    return (oldest?.at ?? 0) + window;
  };
  if (month >= perMonth) {
    return { why: `The last 31 days are at ${count(month)} emails, and this stops at ${count(perMonth)}, to leave the rest for sign-in codes.`,
      until: Math.max(rolling ? 0 : next, opens(perMonth, 31 * DAY)) };
  }
  if (rolling && day >= perDay) return { why: `The release email reached its limit of ${count(perDay)} in 24 hours.`, until: opens(perDay, DAY) };
  if (day >= perDay) return { why: `Today is at ${count(day)} emails, and this stops at ${count(perDay)}, to leave the rest for sign-in codes.`, until: next };
  return null;
}

/** Runs `send` `perMinute` times a minute, never two at once. Returns what stops it. */
export function atPace(perMinute: number, send: () => Promise<void>): () => void {
  let sending = false;
  const timer = setInterval(async () => {
    if (sending) return;
    sending = true;
    try { await send(); }
    catch { console.error("a round of mail failed"); }
    finally { sending = false; }
  }, MINUTE / perMinute);
  return () => clearInterval(timer);
}

// What the panel shows.

export interface ReleaseMailState {
  phase: "ready" | "sending" | "paused" | "sent";
  /** Who a press would send to now, by the email they'd get; the moment they were counted. */
  next: Record<ReleaseList, number>;
  nextTotal: number;
  countedAt: number;
  /** When the owner last had this very email. `testStale`: they had one that has changed since. */
  testedAt: number | null;
  testStale: boolean;
  startedAt: number | null;
  finishedAt: number | null;
  sent: number;
  left: number;
  refused: number;
  unconfirmed: number;
  /** Refused, and still on a list. */
  canRetry: number;
  /** Why it's paused, if not by the owner; or that this database comes from a backup. */
  note: string | null;
  /** While it's sending but can't just now: why, and when it goes on. */
  waiting: { why: string; until: number } | null;
  used: { day: number; month: number };
  /** How long sending to everyone in `next` takes at the set pace: under a day in minutes, or else in days. */
  takes: { minutes: number } | { days: number };
}

export function releaseMailState(deps: Deps): ReleaseMailState {
  const { db, config } = deps;
  const run = readRun(deps);
  const now = deps.clock.now();
  const next: Record<ReleaseList, number> = { launch: 0, windows: 0, linux: 0 };
  for (const row of db.all<{ version: ReleaseList; n: number }>(`SELECT version, COUNT(*) AS n FROM (${PEOPLE}) GROUP BY version`, now)) next[row.version] = row.n;
  const nextTotal = next.launch + next.windows + next.linux;
  const ended = { sent: 0, refused: 0, unconfirmed: 0 };
  for (const row of db.all<{ outcome: keyof typeof ended; n: number }>("SELECT outcome, COUNT(*) AS n FROM release_mail WHERE outcome IS NOT NULL GROUP BY outcome")) ended[row.outcome] = row.n;
  const left = run.until_at === null ? { n: 0, at: null }
    : db.get<{ n: number; at: number | null }>(`SELECT COUNT(*) AS n, MIN(next_at) AS at FROM (${PEOPLE})`, run.until_at)!;
  const phase = !underWay(run) ? (run.until_at === null ? "ready" : "sent") : run.paused ? "paused" : "sending";
  const used = usage(deps, run);

  let waiting: ReleaseMailState["waiting"] = null;
  if (awaitingConfirmation.has(deps)) {
    ended.unconfirmed--;
    left.n++;
  } else if (phase === "sending") {
    const limit = limitReached(deps, run);
    const until = Math.max(run.wait_until, left.at ?? 0);
    if (limit) waiting = { why: limit.why, until: Math.max(limit.until, until) };
    else if (run.wait_until > now || until > now + ASKING_MS) waiting = { why: run.note ?? "The mail service gave no clear answer for the rest.", until };
  }

  const { perMinute, perDay, perMonth } = config.releaseMail;
  const room = Math.max(0, Math.min(perDay - used.day, perMonth - used.month));
  const days = Math.max(Math.ceil((nextTotal - room) / perDay), 31 * Math.ceil((nextTotal - Math.max(0, perMonth - used.month)) / perMonth));
  const testedNow = run.tested === digest(deps);
  return {
    phase, next, nextTotal, countedAt: now,
    testedAt: testedNow ? run.tested_at : null,
    testStale: run.tested !== null && !testedNow,
    startedAt: run.started_at, finishedAt: run.finished_at,
    ...ended, left: left.n,
    canRetry: db.get<{ n: number }>("SELECT COUNT(*) AS n FROM release_mail WHERE outcome = 'refused' AND email IN (SELECT email FROM release_lists)")!.n,
    note: phase === "sending" ? null : run.note,
    waiting, used,
    takes: nextTotal <= room ? { minutes: Math.ceil(nextTotal / perMinute) } : { days: Math.max(1, days) },
  };
}
