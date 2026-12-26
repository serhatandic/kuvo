// Resend's send route as its documentation describes it (read 26 December 2026): an idempotency key
// is remembered for 24 hours, the same request again gets the same answer and sends nothing, and a
// changed one is refused with 409. The clock is the tests' own.
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import type { TestClock } from "./http.ts";

export interface Delivered { to: string; subject: string; text: string; html: string; headers: Record<string, string>; from: string }

/** What happens to one request: answered with this, delivered but its answer lost, or lost on the way. */
export type Outcome = "ok" | "answer-lost" | "request-lost" | { status: number; name: string; message?: string; retryAfter?: number };

export class FakeResend {
  readonly #clock: TestClock;
  readonly #keys = new Map<string, { at: number; body: string }>();
  #server: Server | null = null;
  /** Every mail that reached an inbox. */
  inbox: Delivered[] = [];
  /** Every address it was asked to send to, in order. */
  asked: { to: string; at: number }[] = [];
  /** Decides each request; everything's fine unless a test says otherwise. */
  outcome: (to: string) => Outcome = () => "ok";
  /** Runs once a mail is delivered, before its answer. */
  delivered: () => void | Promise<void> = () => {};
  usage: { day?: number; month?: number } = {};

  constructor(clock: TestClock) { this.#clock = clock; }

  async start(): Promise<void> {
    this.#server = createServer(async (req, res) => {
      const chunks: Buffer[] = [];
      for await (const chunk of req) chunks.push(chunk as Buffer);
      const body = Buffer.concat(chunks).toString();
      const mail = JSON.parse(body);
      const to: string = mail.to[0];
      const now = this.#clock.now();
      this.asked.push({ to, at: now });
      const outcome = this.outcome(to);
      if (outcome === "request-lost") return void req.socket.destroy();
      const refuse = (status: number, name: string, message = "", retryAfter?: number) => {
        res.writeHead(status, { "content-type": "application/json", ...(retryAfter ? { "retry-after": String(retryAfter) } : {}) });
        res.end(JSON.stringify({ statusCode: status, name, message }));
      };
      if (typeof outcome === "object") return refuse(outcome.status, outcome.name, outcome.message, outcome.retryAfter);
      const key = String(req.headers["idempotency-key"] ?? "");
      const known = this.#keys.get(key);
      if (known && now - known.at < 24 * 60 * 60_000) {
        if (known.body !== body) return refuse(409, "invalid_idempotent_request");
      } else {
        this.#keys.set(key, { at: now, body });
        this.inbox.push({ ...mail, to });
        await this.delivered();
      }
      if (outcome === "answer-lost") return void req.socket.destroy();
      res.writeHead(200, { "content-type": "application/json",
        ...(this.usage.day === undefined ? {} : { "x-resend-daily-quota": String(this.usage.day) }),
        ...(this.usage.month === undefined ? {} : { "x-resend-monthly-quota": String(this.usage.month) }) });
      res.end(JSON.stringify({ id: "email_1" }));
    });
    await new Promise<void>((resolve) => this.#server!.listen(0, "127.0.0.1", resolve));
  }

  get endpoint(): string { return `http://127.0.0.1:${(this.#server!.address() as AddressInfo).port}/emails`; }

  async stop(): Promise<void> {
    this.#server!.closeAllConnections();
    await new Promise<void>((resolve) => this.#server!.close(() => resolve()));
  }
}
