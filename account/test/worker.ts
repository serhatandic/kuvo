// The real Worker as the tests run it: the same routes and D1, with a clock the tests move and a
// mail catcher they read.
import { createWorker, realDeps } from "../src/app.ts";
import type { Clock } from "../src/clock.ts";
import type { Env } from "../src/config.ts";
import type { Deps } from "../src/deps.ts";
import type { Mail, Mailer } from "../src/mail.ts";

export const START = Date.parse("2026-12-01T09:00:00Z");

export class TestClock implements Clock {
  at = START;
  now(): number {
    return this.at;
  }
  advance(ms: number): void {
    this.at += ms;
  }
}

export class MailCatcher implements Mailer {
  sent: Mail[] = [];
  failing = false;
  async send(mail: Mail): Promise<void> {
    if (this.failing) throw new Error("the catcher was told to fail");
    this.sent.push(mail);
  }
  to(address: string): Mail[] {
    return this.sent.filter((m) => m.to === address);
  }
  /** The code in the newest sign-in mail to `address`. */
  codeFor(address: string): string {
    const mail = this.to(address).findLast((m) => m.subject.endsWith("is your Kuvo sign-in code"));
    const code = mail?.subject.split(" ")[0];
    if (!code) throw new Error(`no sign-in code was sent to ${address}`);
    return code;
  }
}

export const clock = new TestClock();
export const mail = new MailCatcher();

const testDeps = (env: Env): Deps => ({ ...realDeps(env), clock, mailer: mail });

/** The deps the Worker runs on, for driving the seams later slices call (such as recordSale). */
export const depsFor = testDeps;

export default createWorker(testDeps);
