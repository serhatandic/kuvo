// OpenCode's HTTP boundary for sign-ins: the surface the box checks before it starts OpenCode, and
// its sign-ins kept as OpenCode keeps them, in the `credential` table of its own database (beside
// its data folder, as `opencode-sign-ins.mjs` reads it). Only fake keys. A `.refuse` file beside
// the database refuses new sign-ins, as a store that isn't ready does.
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("opencode v2.2.6"); process.exit(0); }
if (args.includes("--help")) {
  console.log(args.includes("serve") ? "serve --hostname --port" : "api GET");
  process.exit(0);
}
const port = Number(args[args.indexOf("--port") + 1]);
const memory = process.env.OPENCODE_DB === ":memory:";
const data = path.join(process.env.XDG_DATA_HOME ?? path.join(process.env.HOME, ".local", "share"), "opencode");
const database = memory ? ":memory:" : path.join(data, "opencode.db");
if (!memory) fs.mkdirSync(data, { recursive: true });
const db = new DatabaseSync(database);
db.exec(`CREATE TABLE IF NOT EXISTS credential (id text PRIMARY KEY, integration_id text, label text NOT NULL,
  value text NOT NULL, connector_id text, method_id text, active integer, time_created integer NOT NULL,
  time_updated integer NOT NULL);`);
const rows = () => db.prepare("SELECT id, integration_id, label, value, active FROM credential ORDER BY time_created, id").all()
  .map(row => ({ id: row.id, integrationID: row.integration_id, label: row.label, value: JSON.parse(row.value), active: row.active === 1 }));
const password = process.env.OPENCODE_SERVER_PASSWORD ?? process.env.OPENCODE_PASSWORD;
const authorized = req => req.headers.authorization === "Basic " + Buffer.from(`opencode:${password}`).toString("base64");

http.createServer(async (req, res) => {
  let bytes = "";
  for await (const chunk of req) bytes += chunk;
  const at = new URL(req.url, "http://standin").pathname;
  const reply = (status, value) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
  if (!authorized(req)) return reply(401, { message: "Unauthorized" });
  if (at === "/api/event") {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write('data: {"type":"server.connected","data":{}}\n\n');
    return;
  }
  if (at === "/openapi.json") return reply(200, { paths: {
    "/api/experimental/session/import": { post: {} },
    "/api/experimental/session/{sessionID}/export": { get: {} },
  } });
  if (at === "/api/credential" && req.method === "GET") return reply(200, { data: rows() });
  if (at === "/api/credential" && req.method === "POST") {
    if (!memory && fs.existsSync(database + ".refuse")) return reply(503, { message: "The credential store is not ready." });
    const given = JSON.parse(bytes);
    const id = "crd_" + crypto.randomBytes(8).toString("hex");
    const now = Date.now();
    db.prepare("INSERT INTO credential VALUES (?, ?, ?, ?, NULL, NULL, ?, ?, ?)")
      .run(id, given.integrationID, given.label ?? "", JSON.stringify(given.value), given.activate === false ? 0 : 1, now, now);
    return reply(200, { data: rows().find(row => row.id === id) });
  }
  // (Its providers, as soon as it answers: OpenCode's sign-in service waits for them.)
  if (at === "/api/integration") return reply(200, { data: ["anthropic", "openai", "github-copilot"].map(id => ({ id, connections: [] })) });
  if (["/api/session", "/api/provider", "/api/model"].includes(at)) return reply(200, { data: [] });
  return reply(404, { message: "Not found" });
}).listen(port, "127.0.0.1");
