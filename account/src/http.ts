// Carries requests between node:http and the service's web Request/Response handler.

import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { Service } from "./app.ts";

/** Nothing the service takes is anywhere near this; bigger bodies are refused before they're read. */
const MAX_BODY_BYTES = 64 * 1024;

export interface HttpOptions {
  /** Behind nginx on this host: the client's address is in X-Real-IP (nginx sets it from CF-Connecting-IP). */
  trustProxy: boolean;
}

function clientIp(req: IncomingMessage, options: HttpOptions): string | null {
  if (!options.trustProxy) return req.socket.remoteAddress ?? null;
  const header = req.headers["x-real-ip"];
  const value = Array.isArray(header) ? header[0] : header;
  return value?.trim() || null;
}

async function readBody(req: IncomingMessage): Promise<Buffer | "too_large"> {
  const declared = Number(req.headers["content-length"] ?? 0);
  if (declared > MAX_BODY_BYTES) return "too_large";
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req as AsyncIterable<Buffer>) {
    size += chunk.length;
    if (size > MAX_BODY_BYTES) return "too_large";
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

async function send(res: ServerResponse, response: Response): Promise<void> {
  const headers: Record<string, string> = {};
  response.headers.forEach((value, name) => {
    headers[name] = value;
  });
  headers["cache-control"] ??= "no-store";
  res.writeHead(response.status, headers);
  res.end(Buffer.from(await response.arrayBuffer()));
}

export function createHttpServer(service: Service, options: HttpOptions): Server {
  const server = createServer(async (req, res) => {
    try {
      // Check the original target before URL parsing, routing or reading a body. All route
      // names and IDs use unreserved characters. The query is separate and may be encoded.
      const target = req.url ?? "";
      const path = target.split("?", 1)[0]!;
      if (!/^\/[A-Za-z0-9._~/-]*$/.test(path) || path.includes("//") || path.split("/").some(part => part === "." || part === "..")) {
        await send(res, Response.json({ error: "bad_path" }, { status: 400 }));
        return;
      }
      const method = req.method ?? "GET";
      const body = method === "GET" || method === "HEAD" ? null : await readBody(req);
      if (body === "too_large") {
        await send(res, Response.json({ error: "too_large" }, { status: 413 }));
        req.destroy();
        return;
      }
      const headers = new Headers();
      for (const [name, value] of Object.entries(req.headers)) {
        if (value === undefined) continue;
        for (const each of Array.isArray(value) ? value : [value]) headers.append(name, each);
      }
      // The host is fixed: the URL only carries the path and query to the router.
      const request = new Request(new URL(target, "http://account.local"), {
        method,
        headers,
        body: body && body.length > 0 ? new Uint8Array(body) : null,
      });
      await send(res, await service.handle(request, clientIp(req, options)));
    } catch (error) {
      // Do not log a raw error: parsing HTTP can include a client address or headers.
      console.error("request failed before the service saw it");
      if (!res.headersSent) res.writeHead(500, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "internal" }));
    }
  });
  // Not being able to listen ends the service, as ever; one connection it couldn't take in (the host
  // is short of something) is only that connection.
  server.on("error", (error) => {
    if (!server.listening) throw error;
    console.error("a connection couldn't be taken in");
  });
  return server;
}
