import { coldStart, slowStart } from "./stand-ins/slow-start.mjs";
// The OpenCode v2.2.6 HTTP boundary, just for native rewind scenarios, the
// turns OpenCode begins by itself, and a turn under way through a box update. It keeps
// native history separately from Kuvo, including data never sent as chat rows.
import fs from "node:fs";
import http from "node:http";

const args = process.argv.slice(2);
coldStart(args[0] + ".cold-start", fs);
if (args.includes("--help") || args.includes("--version")) {
  const gate = args[0] + (args.includes("--help") ? ".slow-help" : ".slow-version");
  if (fs.existsSync(gate)) await slowStart(gate, fs);
}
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
// Subagent sessions whose read it answers only after this many milliseconds.
const slowChildren = new Map();
// Sessions whose interrupt it acts on only after this many milliseconds, and only if still asked.
const slowInterrupts = new Map();
// Runs that wait for an answer, by the permission or form they asked for (`row`, as it lists them).
const asking = new Map();
let afterGap;
// Commands left running, by their shell ID.
const shells = new Map();
let streamReady;
const connected = new Promise(resolve => { streamReady = resolve; });
let sequence = prior.sequence;
const keep = () => fs.writeFileSync(saved, JSON.stringify({sessions: [...sessions], sequence}));
function heard(value) { fs.appendFileSync(file, JSON.stringify(value) + "\n"); }
function publish(type, data) {
  // The HTTP history is authoritative even if the feed drops this event.
  if (["session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"].includes(type)) {
    const record = sessions.get(data.sessionID);
    const answer = record?.messages.findLast(row => row.type === "assistant");
    if (answer) {
      const prior = record.messages.slice(0, record.messages.indexOf(answer));
      answer.parentID = prior.findLast(row => row.type === "user" || row.type === "synthetic")?.id;
      answer.outcome = type.split(".").at(-1);
      answer.error = data.error;
      keep();
    }
  }
  for (const stream of streams) stream.write(`data: ${JSON.stringify({ type, data })}\n\n`);
}
// The event feed breaks: what's said until the box listens again reaches nobody.
function dropFeed() {
  for (const stream of streams) stream.destroy();
  streams.clear();
}
function finish(id, data, words) {
  const record = sessions.get(id);
  record.active = false;
  keep();
  publish("session.text.ended", {...data, text: words});
  publish("session.step.ended", data);
  publish("session.execution.succeeded", {sessionID: id});
  // What was sent meanwhile begins the next run.
  const waiting = (record.inbox ?? []).splice(0);
  if (!waiting.length) return;
  const step = `asst_${++sequence}`, next = {sessionID: id, assistantMessageID: step};
  for (const item of waiting) record.messages.push({id: item.id, type: "user", text: item.payload.text});
  record.messages.push({id: step, type: "assistant"});
  record.active = true;
  publish("session.execution.started", {sessionID: id});
  for (const item of waiting) publish("session.inbox.delivered", {sessionID: id, inboxID: item.id});
  publish("session.step.started", next);
  finish(id, next, "Answered.");
}
let warming = true;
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
  if (warming && at === "/api/session" && process.env.OPENCODE_DB === ":memory:" && fs.existsSync(file + ".slow-provider")) {
    warming = false;
    return reply(503, {});
  }
  if (at === "/api/provider" && process.env.OPENCODE_DB === ":memory:" && fs.existsSync(file + ".slow-provider")) {
    await slowStart(file + ".slow-provider", fs);
  }
  if (at === "/api/credential") return reply(200, {data: []});
  if (["/api/integration", "/api/model", "/api/provider"].includes(at)) {
    // (What it lists, where a scenario says: `{model: [...], provider: [...], integration: [...]}`.)
    const listed = fs.existsSync(file + ".lists") ? JSON.parse(fs.readFileSync(file + ".lists", "utf8")) : {};
    return reply(200, {data: listed[at.slice(5)] ?? []});
  }
  if (at === "/openapi.json") return reply(200, {paths: {
    "/api/experimental/session/import": {post: {}},
    "/api/experimental/session/{sessionID}/export": {get: {}},
  }});
  if (at === "/api/session/active" && fs.existsSync(file + ".active-reads")) heard({kind: "active-read"});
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
  const shell = at.match(/^\/api\/shell\/([^/]+)(\/output)?$/);
  if (shell && shells.has(shell[1])) {
    return reply(200, {data: shell[2] ? {output: "", size: 0} : shells.get(shell[1])});
  }
  const match = at.match(/^\/api\/session\/([^/]+)(?:\/(.*))?$/);
  if (at.startsWith("/api/experimental/session/") && at.includes("/instructions/")) return reply(204);
  if (match && slowChildren.has(match[1])) {
    // A subagent's session read that OpenCode is slow to answer (and then doesn't know).
    heard({kind: "child-read", session: match[1]});
    await new Promise(resolve => setTimeout(resolve, slowChildren.get(match[1])));
    return reply(404, {message: "Not found"});
  }
  if (!match || !sessions.has(match[1])) return reply(404, {message: "Not found"});
  const [, id, op] = match, {info, messages} = sessions.get(id);
  if (!op) return reply(200, {data: info});
  if ((op === "inbox" || op === "message/msg_steer") && messages.some(row => row.id === "msg_steer")
      && fs.existsSync(file + ".steer-loss") && fs.readFileSync(file + ".steer-loss", "utf8") === "live-timeout") {
    heard({kind: "receipt-timeout", op});
    // Admission survived. The listener's three-second lookup cannot finish.
    await new Promise(resolve => setTimeout(resolve, 3400));
    return reply(503, {});
  }
  if (op.startsWith("message/")) {
    const found = messages.find(row => row.id === op.slice(8));
    if (found?.id === "msg_steer") heard({kind: "receipt-read", source: "message", session: id});
    return found ? reply(200, {data: found}) : reply(404, {message: "Message not found"});
  }
  if (op === "message") {
    const query = new URL(req.url, "http://standin").searchParams;
    const ordered = query.get("order") === "desc" ? [...messages].reverse() : messages;
    return reply(200, {data: query.has("limit") ? ordered.slice(0, Number(query.get("limit"))) : ordered});
  }
  if (op === "inbox") {
    if (fs.existsSync(file + ".steer-loss")) heard({kind: "receipt-read", source: "inbox", session: id});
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
  if (op === "interrupt" && slowInterrupts.has(id)) {
    // (Whoever asked went away meanwhile: it never reached OpenCode.)
    let gone = false;
    res.on("close", () => { gone = !res.writableFinished; });
    await new Promise(resolve => setTimeout(resolve, slowInterrupts.get(id)));
    if (gone) { heard({kind: "interrupt-dropped", session: id}); return; }
  }
  if (op === "interrupt") {
    heard({kind: "interrupt", wasActive: Boolean(sessions.get(id).active)});
    for (const [ask, run] of asking) if (run.id === id) asking.delete(ask);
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
    // A steer leaves the original turn running. Send Now already interrupted it.
    const record = sessions.get(id);
    if (record.active) {
      const data = {sessionID: id, assistantMessageID: messages.findLast(row => row.type === "assistant").id};
      record.active = false;
      keep();
      publish("session.text.ended", {...data, text: "Finished naturally."});
      publish("session.step.ended", data);
      publish("session.execution.succeeded", {sessionID: id});
    }
    pendingSteers.get(id).destroy();
    pendingSteers.delete(id);
    return reply(200, {});
  }
  if (op === "fixture-slow-child") {
    // The turn under way calls a subagent OpenCode is slow to tell about.
    const data = {sessionID: id, assistantMessageID: messages.at(-1).id};
    slowChildren.set(body.child, body.delay);
    publish("session.tool.called", {...data, id: "call_slow", name: "subagent",
      input: {sessionID: body.child, description: "A slow subagent", prompt: "Look around."}});
    publish("session.tool.progress", {...data, id: "call_slow", metadata: {sessionID: body.child}});
    return reply(200, {});
  }
  if (op === "fixture-slow-interrupt") {
    slowInterrupts.set(id, body.delay);
    return reply(200, {});
  }
  if (op === "fixture-end") {
    // The turn under way ends, said on whichever event stream listens now.
    const answer = messages.at(-1);
    // The history and the feed must agree on the ordinal of each text block.
    (answer.content ??= []).push({type: "text", text: body.words});
    answer.time = {completed: Date.now()};
    finish(id, {sessionID: id, assistantMessageID: answer.id}, body.words);
    heard({kind: "ended", session: id, listening: streams.size});
    return reply(200, {});
  }
  if (op === "fixture-read") {
    // The step under way ends with these words, and the next one begins with what's waiting.
    const record = sessions.get(id);
    const before = messages.at(-1), told = {sessionID: id, assistantMessageID: before.id};
    before.content = [{type: "text", text: body.before}];
    before.time = {completed: Date.now()};
    publish("session.text.ended", {...told, text: body.before});
    publish("session.step.ended", told);
    for (const item of (record.inbox ?? []).splice(0)) {
      messages.push({id: item.id, type: "user", text: item.payload.text});
      publish("session.inbox.delivered", {sessionID: id, inboxID: item.id});
    }
    const step = `asst_${++sequence}`;
    messages.push({id: step, type: "assistant"});
    keep();
    publish("session.step.started", {sessionID: id, assistantMessageID: step});
    return reply(200, {});
  }
  if (op === "fixture-busy") {
    sessions.get(id).active = true;
    keep();
    return reply(200, {});
  }
  if (op === "fixture-shell-running") {
    // A command left running prints, with no turn under way.
    publish("session.tool.progress", {sessionID: id, id: "call_left", metadata: {shellID: "sh_left", status: "running"}});
    return reply(200, {});
  }
  if (op === "fixture-shell-left") {
    // The turn under way leaves a command running.
    const data = {sessionID: id, assistantMessageID: messages.at(-1).id};
    shells.set("sh_left", {id: "sh_left", status: "running", command: "npm run build"});
    publish("session.tool.called", {...data, id: "call_left", name: "shell", input: {command: "npm run build", background: true}});
    publish("session.tool.success", {...data, id: "call_left", metadata: {shellID: "sh_left", status: "running"},
      content: [{type: "text", text: "Running."}]});
    return reply(200, {});
  }
  if (op === "fixture-drop-feed") {
    dropFeed();
    afterGap = {id, ask: body.ask, words: body.words};
    return reply(200, {});
  }
  if (op === "fixture-ask") {
    // The turn under way asks. `gap`: its feed breaks just before. `stale`: still listed once
    // answered. `failures`: how many answers it fails to take first.
    const data = {sessionID: id, assistantMessageID: messages.at(-1).id};
    const input = {command: "touch built.txt"};
    const row = {id: body.ask, sessionID: id, action: "shell", resources: [input.command], source: {type: "tool", id: "call_own"}};
    publish("session.tool.called", {...data, id: "call_own", name: "shell", input});
    if (body.gap) dropFeed();
    asking.set(body.ask, {id, data, row, stale: body.stale, failures: body.failures ?? 0});
    publish("permission.asked", row);
    return reply(200, {});
  }
  if (op === "fixture-shell-ended") {
    // A command left running ended: its report begins a run nobody sent anything for.
    const told = {sessionID: id, inboxID: body.report};
    const again = messages.findIndex(row => row.id === body.report);
    const step = again < 0 ? `asst_${++sequence}` : messages[again + 1].id;
    const data = {sessionID: id, assistantMessageID: step};
    if (again < 0) {
      sessions.get(id).active = true;
      messages.push({id: body.report, type: "synthetic", text: "The command ended.", metadata: {source: "shell"}});
      messages.push({id: step, type: "assistant"});
      keep();
      heard({kind: "own-run", session: id, report: body.report});
    }
    if (shells.has("sh_left")) Object.assign(shells.get("sh_left"), {status: "exited", exit: 0});
    if (body.gap) dropFeed();
    publish("session.inbox.enqueued", {...told, item: {type: "synthetic", payload: {metadata: {source: "shell", shellID: "sh_left"}}}});
    publish("session.execution.started", {sessionID: id});
    publish("session.inbox.delivered", told);
    // (Its model takes this long to begin.)
    if (body.delay) await new Promise(resolve => setTimeout(resolve, body.delay));
    publish("session.step.started", data);
    // (Told again, it has nothing new to say.)
    if (again >= 0) publish("session.execution.succeeded", {sessionID: id});
    else if (body.form) {
      const form = {...body.form, sessionID: id};
      asking.set(form.id, {id, data, words: body.words, form: true, row: form});
      publish("form.created", {sessionID: id, form});
    } else if (body.ask) {
      const permission = body.permission ?? {action: "shell", resources: ["touch built.txt"]};
      const row = {id: body.ask, sessionID: id, ...permission, source: {type: "tool", id: "call_own"}};
      asking.set(body.ask, {id, data, words: body.words, row});
      publish("session.tool.called", {...data, id: "call_own", name: permission.action, input: permission.metadata ?? {command: "touch built.txt"}});
      publish("permission.asked", row);
    } else if (!body.hold) finish(id, data, body.words);
    return reply(200, {});
  }
  if (op === "permission" || op === "form") {
    const data = [...asking.values()].filter(run => run.id === id && Boolean(run.form) === (op === "form")).map(run => run.row);
    reply(200, {data});
    // Let the scenario see the new feed processed a read that actually listed this permission.
    if (op === "permission" && afterGap?.id === id && streams.size && data.some(row => row.id === afterGap.ask)) {
      publish("session.text.ended", {...asking.get(afterGap.ask).data, text: afterGap.words});
      afterGap = undefined;
    }
    return;
  }
  if (/^form\/[^/]+(\/reply)?$/.test(op)) {
    const ask = decodeURIComponent(op.split("/")[1]), run = asking.get(ask);
    if (run?.id !== id) return reply(404, {});
    heard({kind: "form", method: req.method, op, body});
    asking.delete(ask);
    reply(204);
    publish(req.method === "DELETE" ? "form.cancelled" : "form.replied", {sessionID: id, requestID: ask});
    finish(id, run.data, run.words);
    return;
  }
  if (/^permission\/[^/]+\/reply$/.test(op)) {
    const ask = decodeURIComponent(op.split("/")[1]), run = asking.get(ask);
    if (run?.failures > 0) {
      run.failures--;
      heard({kind: "permission-failed", id: ask, decision: body.decision});
      return reply(500, {message: "Not now"});
    }
    heard({kind: "permission", id: ask, decision: body.decision});
    if (!run || run.answered) return reply(404, {message: "No such permission"});
    run.answered = true;
    if (!run.stale) asking.delete(ask);
    reply(204);
    publish("permission.replied", {sessionID: id, requestID: ask, reply: body.decision});
    publish("session.tool.success", {...run.data, id: "call_own", content: [{type: "text", text: "Built."}]});
    if (run.words !== undefined) finish(id, run.data, run.words);
    return;
  }
  if (op === "prompt") {
    await connected;
    // Snapshot before the submitted prompt. The assertion uses this context,
    // not the portable history attached to the newly submitted prompt.
    heard({kind: "prompt", session: id, id: body.id, text: body.text, context: [...messages]});
    if (body.id === "msg_noreceipt" && !fs.existsSync(file + ".allow")) return res.destroy();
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
      if (fs.existsSync(file + ".exit-after-admitting")) {
        // The inbox is durable. The process dies after the HTTP receipt
        // and before OpenCode starts a step for this message.
        record.active = false;
        item.payload = {text: body.text};
        keep();
        res.once("finish", () => process.exit(1));
        return reply(200, {data: item});
      }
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
      else if (mode === "message" || mode === "live-timeout") messages.push({ id: body.id, type: "user", text: body.text });
      // No HTTP answer and no native event: the resident must inspect the native receipt
      // after it stops and starts again, not send another prompt.
      keep();
      heard({kind: "handoff-cut", mode});
      if (mode.startsWith("live-")) pendingSteers.set(id, res);
      return;
    }
    if (record.active && fs.existsSync(file + ".hold")) {
      // Sent while a turn works: it waits in OpenCode's inbox until the next step (`fixture-read`).
      const item = {id: body.id, type: "user", sessionID: id, delivery: "steer", payload: {text: body.text}};
      record.inbox = [...record.inbox ?? [], item];
      keep();
      reply(200, {data: item});
      publish("session.inbox.enqueued", {sessionID: id, inboxID: body.id, item});
      return;
    }
    messages.push({id: body.id, type: "user", text: body.text});
    const answer = `asst_${++sequence}`;
    messages.push({id: answer, type: "assistant", nativeToolResult: `native result for ${body.id}`});
    keep();
    const data = {sessionID: id, assistantMessageID: answer};
    if (body.id === "msg_lostresponse") res.destroy();
    else reply(200, {});
    publish("session.inbox.delivered", {sessionID: id, inboxID: body.id});
    publish("session.step.started", data);
    if (fs.existsSync(file + ".commands")) {
      record.active = true;
      let step = data;
      for (const { id: call, command, output, text } of JSON.parse(fs.readFileSync(file + ".commands", "utf8"))) {
        publish("session.text.delta", {...step, ordinal: 0, delta: text});
        publish("session.text.ended", {...step, ordinal: 0, text});
        publish("session.tool.input.started", {...step, id: call, name: "shell"});
        publish("session.tool.called", {...step, id: call, input: {command}});
        const content = [{type: "text", text: output}];
        publish("session.tool.success", {...step, id: call, content, metadata: {exit: 0}});
        messages.at(-1).content = [{type: "text", text}, {type: "tool", id: call, name: "shell",
          state: {status: "completed", input: {command}, content, metadata: {exit: 0}}}];
        publish("session.step.ended", {...step, finish: "tool-calls"});
        step = {sessionID: id, assistantMessageID: `asst_${++sequence}`};
        messages.push({id: step.assistantMessageID, type: "assistant"});
        publish("session.step.started", step);
      }
      keep();
      return;
    }
    if (fs.existsSync(file + ".failure")) {
      const error = JSON.parse(fs.readFileSync(file + ".failure", "utf8"));
      fs.unlinkSync(file + ".failure");
      publish("session.step.failed", {...data, error});
      publish("session.execution.failed", {sessionID: id, error});
      return;
    }
    // (Left under way until a test ends it: `fixture-end`.)
    if (mode || fs.existsSync(file + ".hold")) {
      record.active = true;
      messages.at(-1).content = [{type: "text", text: "Working."}];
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
if (fs.existsSync(file + ".slow-start")) await slowStart(file + ".slow-start", fs);
server.listen(port, "127.0.0.1");
