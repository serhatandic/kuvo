// Side chats (#5639): a session of its own beside a conversation, on Claude Code and on Codex.
// Real: the native box, its session store, its turns, its agent tools (read_conversation,
// send_message), its lists and routes. Stand-ins: the scripted Claude Code and Codex programs
// (no account, no model), which play what each turn does: a page fetched, a file read, an answer.
// A side chat starts in its conversation's folder on its model, is told which conversation it's
// beside, reads that conversation as it is now, takes a picture like any message, runs tools like
// any turn, and never writes into the conversation, which carries on as it was.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until } from "./adapter.mjs";
import { result, scriptedClaude, streams, toolCalls, toolResult, texts } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";

const headers = { "x-kuvo-from": "app" };
// A 1×1 PNG, pasted.
const picture = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const item = (method, value) => [method, { item: value }];

const agents = [
  {
    name: "Claude Code",
    start: scriptedClaude,
    model: "opus",
    answer: (fixture, line, text) => fixture.script(line, [...streams("$UUID", [{ type: "text", text }]), result(["$UUID"])]),
    // A page fetched and a file read, then the answer: Claude Code's own tools.
    working: (fixture, line, file, text) => fixture.script(line, [
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_fetch", name: "WebFetch", input: { url: "https://example.test/rfc9110", prompt: "What is 409?" } }]),
      toolResult("toolu_fetch", "409 Conflict: the request conflicts with the current state of the target resource."),
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_read", name: "Read", input: { file_path: file } }]),
      toolResult("toolu_read", "export const status = 409;"),
      ...streams("$UUID", [{ type: "text", text }]),
      result(["$UUID"]),
    ]),
    /** What started the side chat's agent, and every message it was sent, as it heard them. */
    heard: (fixture, line) => {
      const heard = fixture.heard();
      const pid = heard.find(each => each.type === "user" && JSON.stringify(each.message?.content ?? "").includes(line))?.pid;
      return heard.filter(each => each.pid === pid);
    },
    sawPicture: heard => heard.some(each => each.type === "user" && Array.isArray(each.message?.content) && each.message.content.some(part => part.type === "image" && part.source?.media_type === "image/png")),
  },
  {
    name: "Codex",
    start: scriptedCodex,
    model: "gpt-test",
    answer: (fixture, line, text) => fixture.script(line, [item("item/completed", { type: "agentMessage", id: "answer-" + line.length, text })]),
    // A web page opened and a file read, then the answer: Codex's own tools.
    working: (fixture, line, file, text) => fixture.script(line, [
      item("item/completed", { type: "webSearch", id: "web1", query: "RFC 9110 409", action: { type: "openPage", url: "https://example.test/rfc9110" } }),
      item("item/completed", { type: "commandExecution", id: "read1", command: `cat ${file}`, status: "completed", exitCode: 0, aggregatedOutput: "export const status = 409;" }),
      item("item/completed", { type: "agentMessage", id: "side-answer", text }),
    ]),
    // (Every thread started, the conversation's among them, whose instructions never name a side
    // chat; and the side chat's turn.)
    heard: (fixture, line) => [...fixture.sent("thread/start"), ...fixture.sent("turn/start").filter(each => JSON.stringify(each.params.input).includes(line))],
    sawPicture: heard => heard.some(each => each.method === "turn/start" && each.params.input.some(part => (part.type === "image" && part.url?.startsWith("data:image/png")) || (part.type === "localImage" && part.path))),
  },
];

for (const agent of agents) {
  test(`${agent.name}: a side chat is a session of its own that reads the conversation, runs tools, takes a picture and leaves the conversation as it was`, { timeout: 180000 }, async () => {
    const fixture = await agent.start();
    const main = "ses_sideMain";
    const ask = (method, route, body) => request(fixture.listener, method, route, body, headers, 45000);
    try {
      const folder = path.join(fixture.home, "..", "project");
      fs.mkdirSync(folder, { recursive: true });
      const file = path.join(folder, "status.ts");
      fs.writeFileSync(file, "export const status = 409;\n");
      fixture.seed(main, { directory: folder, model: agent.model });
      agent.answer(fixture, "How should a taken email answer?", "We decided on 409 Conflict, with the insert catching 23505.");
      await fixture.start();
      await fixture.prompt(main, "How should a taken email answer?");
      const before = await fixture.idles(main);

      // Started beside it: in its folder, on its model, marked as its side chat.
      const started = await ask("POST", "kuvo/sessions", { side: main });
      assert.equal(started.status, 200, started.text);
      const side = started.json.session;
      assert.notEqual(side, main);
      assert.equal(fs.realpathSync(started.json.folder), fs.realpathSync(folder));
      assert.equal(started.json.info.metadata.kuvo.sideOf, main);
      assert.equal(started.json.info.model.id, agent.model);
      assert.deepEqual((await ask("GET", `kuvo/sessions/${main}/sides`)).json.sides.map(each => each.session), [side]);
      // Kept out of the session lists' rows a sidebar shows.
      const listed = await until(async () => (await ask("GET", "kuvo/sessions/list")).json.sessions?.[side], "The side chat was never listed.");
      assert.equal(listed.kind, "hidden");
      assert.equal(listed.sideOf, main);

      // A side chat about to start is offered the conversation's model to start on.
      const offered = await ask("GET", `kuvo/models/offered?side=${main}`);
      assert.equal(offered.status, 200, offered.text);
      assert.equal(offered.json.starting?.id, agent.model, offered.text);
      // One started beside a side chat is beside its conversation; an agent can't start one.
      const again = await ask("POST", "kuvo/sessions", { side });
      assert.equal(again.status, 200, again.text);
      assert.equal(again.json.info.metadata.kuvo.sideOf, main);
      const byAgent = await ask("POST", "kuvo/sessions", { side: main, startedBy: main, task: "Look." });
      assert.equal(byAgent.status, 400, byAgent.text);
      // A session of its own: put away (its tab closed) and deleted on its own, the conversation kept.
      const archived = await ask("POST", `kuvo/sessions/${again.json.session}/archive`, { archived: true });
      assert.equal(archived.status, 200, archived.text);
      await until(async () => (await ask("GET", `kuvo/sessions/${main}/sides`)).json.sides.find(each => each.session === again.json.session)?.archived === true, "Put away, it isn't said so.");
      const dropped = await ask("DELETE", `kuvo/sessions/${again.json.session}`, {});
      assert.equal(dropped.status, 200, dropped.text);
      await until(async () => (await ask("GET", `kuvo/sessions/${main}/sides`)).json.sides.map(each => each.session).join() === side, "The deleted side chat is still listed.");

      // It reads the conversation as it is now, through the tool every agent has.
      const read = await ask("POST", "kuvo/agent-tools", { name: "read_conversation", arguments: { of: main }, session: side });
      assert.equal(read.status, 200, read.text);
      assert.equal(read.json.isError, false, read.json.text);
      assert.match(read.json.text, /We decided on 409 Conflict, with the insert catching 23505\./);
      // It never writes into it.
      const wrote = await ask("POST", "kuvo/agent-tools", { name: "send_message", arguments: { to: main, text: "Hello from the side." }, session: side });
      assert.equal(wrote.json.isError, true, wrote.text);
      assert.match(wrote.json.text, /side chat/);

      // A turn of its own: a picture taken, a page fetched, a file read, an answer about both.
      const line = "What does this picture show, and does it match what we decided?";
      agent.working(fixture, line, file, "A red dot; and yes, it matches the 409 decided in the conversation.");
      await fixture.prompt(side, line, { files: [{ uri: picture, name: "pasted.png" }] });
      const rows = await fixture.idles(side, 1, "The side chat's turn never ended.");
      assert.ok(texts(rows).includes("A red dot; and yes, it matches the 409 decided in the conversation."), JSON.stringify(rows.slice(-3)));
      const tools = toolCalls(rows).map(part => part.name);
      assert.ok(tools.some(name => /web(fetch|search)/.test(name)), `a page fetched: ${tools}`);
      assert.ok(tools.some(name => /read|bash|shell|command/.test(name)), `a file read: ${tools}`);
      const heard = agent.heard(fixture, line);
      assert.ok(agent.sawPicture(heard), `the picture reached the agent: ${JSON.stringify(heard).slice(0, 1500)}`);
      const told = JSON.stringify(heard);
      assert.ok(told.includes(`side chat beside`) && told.includes(`read_conversation (of: ${main})`), `told which conversation it's beside: ${told.slice(0, 1500)}`);

      // The conversation is as it was: nothing written into it.
      assert.deepEqual(await fixture.rows(main), before);

      // Deleted with its conversation.
      const gone = await ask("DELETE", `kuvo/sessions/${main}`, {});
      assert.equal(gone.status, 200, gone.text);
      await until(async () => (await ask("GET", `kuvo/sessions/${main}/sides`)).json.sides?.length === 0 && !fs.existsSync(path.join(fixture.home, "agents/sessions", side)), "The side chat outlived its conversation.");
    } finally {
      await fixture.close();
    }
  });
}

test("a file label leaves the side chat's name to the first words, on another line or another turn", async () => {
  const box = await scriptedClaude();
  const main = "ses_fileMain";
  box.seed(main);
  const ask = (method, route, body) => request(box.listener, method, route, body, headers, 45000);
  let n = 0;
  async function send(side, words, name, turn) {
    const files = name ? [{ name, uri: picture }] : [];
    const sent = await ask("POST", `kuvo/sessions/${side}/send`, { id: `msg_file${++n}`, words, files, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    await box.idles(side, turn);
  }
  try {
    for (const line of ["[diagram.png]", "[map.png]", "Explain the key"]) {
      agents[0].answer(box, line, "The blue line is a river.");
    }
    await box.start();
    const start = async () => (await ask("POST", "kuvo/sessions", { side: main })).json.session;
    const diagram = await start(), map = await start();
    await send(diagram, "[diagram.png]\n\nExplain the colours", "diagram.png", 1);
    assert.equal(box.saved(diagram).title, "Explain the colours");
    await send(map, "[map.png]", "map.png", 1);
    assert.equal(box.saved(map).title, "map.png");
    await send(map, "Explain the key", null, 2);
    assert.equal(box.saved(map).title, "Explain the key");
    await until(async () => (await ask("GET", `kuvo/sessions/${main}/sides`)).json.sides
      .some(row => row.session === map && row.title === "Explain the key"), "The side tab didn't get its new title.");
  } finally {
    await box.close();
  }
});

test("the first answer names a session from its native title or one disposable call", async () => {
  const box = await scriptedClaude({
    nativeHistory: true, routineVerdict: "“Map legend colours.”",
    catalog: [
      { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5" },
      { value: "haiku", resolvedModel: "claude-haiku-5-5", displayName: "Haiku 5.5" },
    ],
  });
  const calls = () => fs.readFileSync(path.join(box.env.HOME, "claude-processes.jsonl"), "utf8")
    .trim().split("\n").map(JSON.parse).filter(row => row.args?.includes("--no-session-persistence") && row.args.includes("--print"));
  const parent = "ses_titleMain";
  box.seed(parent);
  const ask = (method, route, body) => request(box.listener, method, route, body, headers, 45000);
  try {
    await box.start();
    for (const native of [true, false]) {
      const id = (await ask("POST", "kuvo/sessions", { side: parent })).json.session;
      const words = native ? "How do I read the map?" : "Why are the lines blue?";
      box.script(words, [{ until: id }, ...streams("$UUID", [{ type: "text", text: "Blue lines are rivers." }]), result(["$UUID"])]);
      const sent = await ask("POST", `kuvo/sessions/${id}/send`, { id: `msg_map${Number(native)}`, words, delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
      await until(() => box.saved(id).firstMessageTitleHash, "The opening words didn't arrive.");
      if (native) {
        const sessionId = await until(() => box.heard().find(row => row.native)?.native, "No native session.");
        const project = fs.realpathSync(box.home).replace(/[^A-Za-z0-9]/g, "-");
        const file = path.join(box.env.HOME, ".claude", "projects", project, sessionId + ".jsonl");
        fs.appendFileSync(file, JSON.stringify({ type: "ai-title", aiTitle: "Reading a map", sessionId }) + "\n");
      }
      box.go(id);
      await box.idles(id);
      const title = native ? "Reading a map" : "Map legend colours";
      await until(async () => (await ask("GET", `kuvo/sessions/${parent}/sides`)).json.sides
        .some(row => row.session === id && row.title === title), () => JSON.stringify(box.saved(id)), 25000);
      assert.equal(calls().length, Number(!native));
      assert.equal(box.saved(id).firstMessageTitleHash, undefined);
      assert.deepEqual(texts(await box.rows(id)), ["Blue lines are rivers."]);
    }
    const [call] = calls();
    assert.equal(call.args[call.args.indexOf("--model") + 1], "haiku");
    assert.equal(call.args[call.args.indexOf("--tools") + 1], "");
  } finally {
    await box.close();
  }
});
