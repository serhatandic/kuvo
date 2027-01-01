// SES v2 on loopback. Every accepted request delivers a new copy, even if the answer is lost.
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

export const sesSettings = {
  MAILER: "ses", SES_REGION: "eu-north-1", SES_ACCESS_KEY_ID: "EXAMPLE", SES_SECRET_ACCESS_KEY: "example",
};

type Part = { Charset: string; Data: string };
interface Request {
  FromEmailAddress: string;
  Destination: { ToAddresses: [string] };
  ReplyToAddresses?: string[];
  Content: { Simple: { Subject: Part; Body: { Text: Part; Html?: Part }; Headers?: { Name: string; Value: string }[] } };
}

export class FakeSes {
  asked: Request[] = [];
  inbox: string[] = [];
  /** Only this next request fails. A retry can then go through. */
  next: "ok" | "silent" | "answer-lost" | "missing-id" | { status: number; type?: string; body?: object } = "ok";

  readonly #server = createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk as Buffer);
    const mail: Request = JSON.parse(Buffer.concat(chunks).toString());
    this.asked.push(mail);
    const outcome = this.next;
    this.next = "ok";
    if (outcome === "silent") return;
    if (typeof outcome === "object") {
      if (outcome.type) res.setHeader("x-amzn-errortype", outcome.type);
      res.writeHead(outcome.status).end(JSON.stringify(outcome.body));
      return;
    }
    this.inbox.push(mail.Destination.ToAddresses[0]);
    if (outcome === "answer-lost") return void req.socket.destroy();
    res.end(JSON.stringify(outcome === "missing-id" ? {} : { MessageId: String(this.inbox.length) }));
  });

  async start(): Promise<void> {
    await new Promise<void>(resolve => this.#server.listen(0, "127.0.0.1", resolve));
  }

  get origin(): string { return `http://127.0.0.1:${(this.#server.address() as AddressInfo).port}`; }

  async stop(): Promise<void> {
    this.#server.closeAllConnections();
    await new Promise<void>(resolve => this.#server.close(() => resolve()));
  }
}
