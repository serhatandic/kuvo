// The OpenCode v2.2.6 HTTP boundary, just for native rewind scenarios. It keeps
// native history separately from Kuvo, including data never sent as chat rows.
import fs from "node:fs";
import http from "node:http";

const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("opencode v2.2.6"); process.exit(0); }
if (args.includes("--help")) {
  console.log(args.includes("serve") ? "serve --hostname --port" : "api GET");
  process.exit(0);
}
const port = Number(args[args.indexOf("--port") + 1]);
const file = args[0];
const saved = file + ".sessions";
const prior = fs.existsSync(saved) ? JSON.parse(fs.readFileSync(saved, "utf8")) : {sessions: [], sequence: 0};
const sessions = new Map(prior.sessions);
const streams = new Set();
const pendingSteers = new Map();
let streamReady;
const connected = new Promise(resolve => { streamReady = resolve; });
let sequence = prior.sequence;
const keep = () => fs.writeFileSync(saved, JSON.stringify({sessions: [...sessions], sequence}));
function heard(value) { fs.appendFileSync(file, JSON.stringify(value) + "\n"); }
function publish(type, data) {
  for (const stream of streams) stream.write(`data: ${JSON.stringify({ type, data })}\n\n`);
}
const server = http.createServer(async (req, res) => {
  let bytes = "";
  for await (const chunk of req) bytes += chunk;
  const body = bytes ? JSON.parse(bytes) : {};
  const at = new URL(req.url, "http://standin").pathname;
  const reply = (status, value) => {
    res.writeHead(status, {"content-type": "application/json"});
    res.end(value === undefined ? "" : JSON.stringify(value));
  };
  if (at === "/api/event") {
    res.writeHead(200, {"content-type": "text/event-stream"});
    res.write('data: {"type":"server.connected","data":{}}\n\n');
    streams.add(res); streamReady(); res.on("close", () => streams.delete(res)); return;
  }
  if (at === "/api/integration" || at === "/api/credential") return reply(200, {data: []});
  if (at === "/api/model" || at === "/api/provider") return reply(200, {data: []});
  if (at === "/openapi.json") return reply(200, {paths: {
    "/api/experimental/session/import": {post: {}},
    "/api/experimental/session/{sessionID}/export": {get: {}},
  }});
  if (at === "/api/session/active") return reply(200, {data: Object.fromEntries(
    [...sessions].filter(([, s]) => s.active).map(([id]) => [id, true]))});
  if (at === "/api/session") {
    if (req.method === "GET") return reply(200, {data: [...sessions.values()].map(s => s.info)});
    const id = body.id ?? `ses_fresh${++sequence}`;
    if (sessions.has(id)) return reply(409, {message: "ID in use"});
    const info = {id, location: body.location, agent: "build", metadata: body.metadata, model: body.model};
    sessions.set(id, {info, messages: []});
    keep();
    heard({kind: "created", session: id});
    return reply(200, {data: info});
  }
  const match = at.match(/^\/api\/session\/([^/]+)(?:\/(.*))?$/);
  if (at.startsWith("/api/experimental/session/") && at.includes("/instructions/")) return reply(204);
  if (!match || !sessions.has(match[1])) return reply(404, {message: "Not found"});
  const [, id, op] = match, {info, messages} = sessions.get(id);
  if (!op) return reply(200, {data: info});
  if (op.startsWith("message/")) {
    const found = messages.find(row => row.id === op.slice(8));
    return found ? reply(200, {data: found}) : reply(404, {message: "Message not found"});
  }
  if (op === "message") return reply(200, {data: messages});
  if (op === "inbox") {
    if (fs.existsSync(file + ".steer-loss")) heard({kind: "receipt-read", session: id});
    return reply(200, {data: sessions.get(id).inbox ?? []});
  }
  if (op?.startsWith("inbox/") && req.method === "DELETE") {
    const record = sessions.get(id);
    const message = op.slice(6);
    record.inbox = (record.inbox ?? []).filter(row => row.id !== message);
    keep();
    heard({kind: "take-back", id: message});
    return reply(204);
  }
  if (op === "interrupt") {
    heard({kind: "interrupt", wasActive: Boolean(sessions.get(id).active)});
    sessions.get(id).active = false;
    keep();
    publish("session.execution.interrupted", {sessionID: id});
    return reply(204);
  }
  if (op === "revert/stage") {
    if (!messages.some(row => row.id === body.messageID)) return reply(404, {message: "Message not found"});
    info.revert = {messageID: body.messageID};
    keep();
    heard({kind: "stage", session: id, ...body});
    return reply(200, {data: info.revert});
  }
  if (op === "revert/commit") {
    if (info.revert) {
      const cut = info.revert.messageID;
      messages.splice(messages.findIndex(row => row.id === cut));
      delete info.revert;
      keep();
      heard({kind: "commit", session: id, cut});
      if (fs.existsSync(file + ".lose-ack")) {
        fs.unlinkSync(file + ".lose-ack");
        // The native operation is durable, but the box never receives its answer.
        return;
      }
    }
    return reply(204);
  }
  if (op === "fixture-finish" && pendingSteers.has(id)) {
    // Let the original turn complete naturally while the refused steer's
    // HTTP response is still out. It has neither inbox entry nor message.
    const record = sessions.get(id);
    const data = {sessionID: id, assistantMessageID: messages.at(-1).id};
    record.active = false;
    keep();
    publish("session.text.ended", {...data, text: "Finished naturally."});
    publish("session.step.ended", data);
    publish("session.execution.succeeded", {sessionID: id});
    pendingSteers.get(id).destroy();
    pendingSteers.delete(id);
    return reply(200, {});
  }
  if (op === "prompt") {
    await connected;
    // Snapshot before the submitted prompt. The assertion uses this context,
    // not the portable history attached to the newly submitted prompt.
    heard({kind: "prompt", session: id, id: body.id, text: body.text, context: [...messages]});
    const mode = fs.existsSync(file + ".steer-loss") ? fs.readFileSync(file + ".steer-loss", "utf8") : "";
    const record = sessions.get(id);
    if (body.id === "msg_stalled" && fs.existsSync(file + ".start-stall")) {
      // The previous visible turn ended, but a native shell-completion
      // continuation started on its own and is stuck. The wake is admitted
      // behind that run, without any event for its own execution.
      record.active = true;
      const item = {id: body.id, type: "user", sessionID: id, delivery: "steer"};
      record.inbox = [item];
      keep();
      heard({kind: "start-stalled", id: body.id});
      reply(200, {data: item});
      // Progress from the older native execution is not acceptance of this
      // queued wake. No inbox.delivered for msg_stalled follows.
      const old = {sessionID: id, assistantMessageID: "asst_previousNativeRun"};
      publish("session.step.started", old);
      publish("session.text.ended", {...old, text: "The older native run."});
      return;
    }
    if (mode && body.id === "msg_steer") {
      if (mode === "inbox") record.inbox = [{ id: body.id, type: "user", sessionID: id, delivery: "steer" }];
      else if (mode === "message") messages.push({ id: body.id, type: "user", text: body.text });
      // No HTTP answer and no native event: the resident must inspect the native receipt
      // after it stops and starts again, not send another prompt.
      keep();
      heard({kind: "handoff-cut", mode});
      if (mode === "live-absent") pendingSteers.set(id, res);
      return;
    }
    messages.push({id: body.id, type: "user", text: body.text});
    const answer = `asst_${++sequence}`;
    messages.push({id: answer, type: "assistant", nativeToolResult: `native result for ${body.id}`});
    keep();
    const data = {sessionID: id, assistantMessageID: answer};
    reply(200, {});
    publish("session.inbox.delivered", {sessionID: id, inboxID: body.id});
    publish("session.step.started", data);
    if (mode) {
      record.active = true;
      keep();
      publish("session.text.ended", {...data, text: "Working."});
      return;
    }
    publish("session.text.ended", {...data, text: "Answered."});
    publish("session.step.ended", data);
    publish("session.execution.succeeded", {sessionID: id});
    return;
  }
  if (op === "model") { info.model = body.model; return reply(200, {data: info}); }
  return reply(404, {message: "Unknown fixture route"});
});
server.listen(port, "127.0.0.1");
