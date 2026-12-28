// A call of Kuvo's own can stand still until the person does something: a card of the browser, a
// request of the Vault. What they write meanwhile reaches the agent at once, in the same turn: the
// call says nothing came of it, and its card is gone (the browser's) or stays for their answer (the
// Vault's). For Claude Code, Codex, Grok Build and Antigravity. (OpenCode, on the real OpenCode:
// agents-opencode.test.mjs.)
// Real: the box, its tool program, Chrome (KUVO_CONFORMANCE_CHROME_BUILD). Stand-ins: the agents.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { once } from "node:events";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, toolCalls, toolResult } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { Tools } from "./agent-tools.mjs";
import { saveSettings } from "./settings-store.mjs";

const id = "ses_card";
const chrome = process.env.KUVO_CONFORMANCE_CHROME_BUILD;
/** A conversation that may use every tool without asking. */
function seed(fixture, session = id, ...agent) {
  const directory = path.join(fixture.home, "projects", session);
  write(path.join(directory, "notes.txt"), "");
  const options = { directory, permissions: [], metadata: { kuvo: { applied: "fullAccess" } } };
  if (typeof agent[0] === "string") fixture.seed(session, agent[0], options);
  else fixture.seed(session, { ...options, ...agent[0] });
}
const WORDS = "Open the page in the panel";
const texts = rows => rows.flatMap(row => row.content ?? []).filter(part => part.type === "text").map(part => part.text).join("");

/** The calls that wait, each with its card and what its agent is told once the person wrote. */
const cards = {
  "a browser card": { name: "browser_ask_user", args: { instruction: "Get past the check" }, kind: "permission", stays: false, told: /wrote to you instead of answering.*nothing was done/s },
  "a Vault request": { name: "vault_run", args: { command: "true", variables: { TOKEN: "STAGING_TOKEN" }, why: "Deploy the release." }, kind: "vault", stays: true, told: /hasn't answered yet: nothing was done/ },
};

async function page(t, answer = () => undefined) {
  const server = http.createServer((req, res) => res.writeHead(200, { "content-type": "text/html" }).end(answer(req) ?? "<!doctype html><title>Check</title><p>One more step</p>"));
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());
  return `http://127.0.0.1:${server.address().port}/`;
}

/** Each agent with its `calls` of Kuvo's tools running, until `go`; then it says `Acting on it.` */
const agents = {
  "Claude Code": async (t, calls) => {
    const claude = await scriptedClaude();
    t.after(() => claude.close());
    seed(claude, id, { model: "default" });
    claude.script("Get the prices", [
      ...streams("$UUID", calls.map((input, n) => ({ type: "tool_use", id: `toolu_${n}`, name: "mcp__kuvo__call_tool", input }))),
      { until: "go" }, ...calls.map((_, n) => toolResult(`toolu_${n}`, "Told.")), ...calls[0].name === "show_in_panel" ? [] : [{ wait: "user" }],
      ...streams("$UUID2", [{ type: "text", text: "Acting on it." }]), result(["$UUID", "$UUID2"]),
    ]);
    return {
      fixture: claude,
      given: () => claude.heard().findLast(line => line.request?.subtype === "mcp_set_servers" && line.request.servers?.kuvo)?.request.servers.kuvo,
      had: words => claude.heard().filter(row => row.type === "user" && JSON.stringify(row.message.content).includes(words)).length,
    };
  },
  // (`later`: its calls of the step after that, until `later`.)
  Codex: async (t, calls, later = []) => {
    const codex = await scriptedCodex();
    t.after(() => codex.close());
    seed(codex);
    const items = [...calls, ...later].map((given, n) => ({ type: "mcpToolCall", id: `call_${n}`, server: "kuvo", tool: "call_tool", arguments: given, status: "inProgress" }));
    // (It takes a message at once, and reads it when its step is over.)
    const step = (items, go) => [
      ...items.map(item => ["item/started", { item }]), { until: go },
      ...items.map(item => ["item/completed", { item: { ...item, status: "completed", result: { content: [] } } }]), { reads: true },
    ];
    codex.script("Get the prices", [
      { names: true }, ...step(items.slice(0, calls.length), "go"), ...later.length ? step(items.slice(calls.length), "later") : [],
      ["item/completed", { item: { type: "agentMessage", id: "acts", text: "Acting on it." } }],
    ]);
    return {
      fixture: codex,
      given: () => ["thread/start", "thread/resume"].flatMap(method => codex.sent(method)).map(line => line.params.config?.["mcp_servers.kuvo"]).filter(Boolean).at(-1),
      had: words => codex.sent("turn/steer").filter(message => JSON.stringify(message.params.input).includes(words)).length,
    };
  },
  "Grok Build": async (t, calls) => {
    const grok = await scriptedCursor({ signedIn: true });
    t.after(() => grok.close());
    seed(grok);
    const steps = calls.map(args => ({ type: "mcp", args: { providerIdentifier: "kuvo", toolName: "call_tool", args } }));
    grok.script("Get the prices", { steps: [
      ...steps.map((toolCall, n) => ({ type: "tool-call-started", callId: `c${n}`, toolCall })), { until: "go" },
      ...steps.map((toolCall, n) => ({ type: "tool-call-completed", callId: `c${n}`, toolCall: { ...toolCall, result: { status: "success", value: { content: [{ text: { text: "Told." } }] } } } })),
      { type: "text-delta", text: "Acting on it." },
    ], result: { status: "finished" } });
    return {
      fixture: grok,
      given: () => {
        const made = grok.heard().findLast(line => ["create", "resume"].includes(line.op) && line.mcpServers)?.mcpServers;
        return Array.isArray(made) ? made.find(server => server.name === "kuvo") : made?.kuvo;
      },
      had: words => grok.steers().filter(message => message.text.includes(words)).length,
    };
  },
  Antigravity: async (t, calls) => {
    const acp = await scriptedAcp();
    t.after(() => acp.close());
    seed(acp, id, providers.agy);
    acp.script("Get the prices", [
      ...calls.flatMap((given, n) => [
        { update: { sessionUpdate: "tool_call", toolCallId: `card${n}`, name: "mcp_kuvo_call_tool", kind: "other", title: "Run mcp_kuvo_call_tool", status: "in_progress", rawInput: given } },
        ...n === calls.length - 1 ? [{ until: "ask" }] : [], { mcp: { name: "call_tool", arguments: given } },
        { update: { sessionUpdate: "tool_call_update", toolCallId: `card${n}`, status: "completed" } },
      ]),
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Acting on it." } } },
    ]);
    const said = () => acp.heard().filter(line => line.mcp).map(line => line.mcp);
    return {
      fixture: acp,
      given: () => ["session/new", "session/load"].flatMap(method => acp.sent(method)).at(-1)?.params.mcpServers.find(server => server.name === "kuvo"),
      // (It takes no message mid-turn: the call it waits on tells it.)
      ask: async () => { acp.go("ask"); return until(() => said()[calls.length - 1], "agy's call never ended", 60000); },
      had: words => said().filter(each => each.text.includes(words)).length,
      prompts: () => acp.sent("session/prompt").length,
    };
  },
};

const call = (fixture, method, route, body) => request(fixture.listener, method, `kuvo/sessions/${id}/${route}`, body, headers, 30000);
const send = async (fixture, message, words, delivery = "steer") => {
  const sent = await call(fixture, "POST", "send", { id: message, words, delivery });
  assert.equal(sent.status, 200, sent.text);
};
const asksOf = async (fixture, kind) => ((await call(fixture, "GET", "asks")).json?.asks ?? []).filter(ask => ask.kind === kind);

function withChrome(fixture) {
  fs.mkdirSync(path.join(fixture.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chrome), path.join(fixture.home, "browser", "current"));
}

/** `agent` at its call's card, on a page of its own where the card is the browser's. */
async function atItsCard(t, agent, card, before) {
  const opens = (card.kind === "permission" || card.url) && { name: "browser_navigate", arguments: { url: card.url ?? await page(t) } };
  const it = await agents[agent](t, [opens, { name: card.name, arguments: card.args }].filter(Boolean), card.later);
  const { fixture } = it;
  if (card.kind === "permission" || card.browser) withChrome(fixture);
  if (card.settings) saveSettings(fixture.home, card.settings);
  await fixture.start();
  if (card.kind === "vault") {
    const item = await until(async () => {
      const added = await request(fixture.listener, "POST", "kuvo/vault/items", card.item ?? { kind: "key", name: "STAGING_TOKEN", values: { value: "made-up-value" } }, headers);
      return added.status !== 503 && (assert.equal(added.status, 200, added.text), added.json.item);
    }, "The Vault never got ready", 30000, 500);
    if (card.grant) {
      const granted = await request(fixture.listener, "POST", "kuvo/vault/grants", { item: item.id, ...card.grant }, headers);
      assert.equal(granted.status, 200, granted.text);
    }
  }
  await fixture.prompt(id, "Get the prices");
  const server = await until(() => it.given(), () => "The agent was never given Kuvo's tools. " + fixture.log().slice(-3000), 30000);
  await until(async () => toolCalls(await fixture.rows(id)).some(call => call.name === `kuvo_${card.name}` && call.state?.status === "running"), "Its step never ran", 30000);
  it.tools = new Tools(server, fixture.env ?? { HOME: fixture.root });
  t.after(() => it.tools.close());
  await it.tools.open();
  if (opens && !it.ask) {
    const opened = await it.tools.call("call_tool", opens);
    assert.equal(opened.isError, false, opened.text);
  }
  await before?.(it);
  it.asked = (it.ask ?? (() => it.tools.call("call_tool", { name: card.name, arguments: card.args })))();
  it.asked.then(said => { it.said = said.text; }, error => { it.said = error.message; });
  return it;
}
const shown = (it, card) => until(async () => (await asksOf(it.fixture, card.kind))[0], () => `No card. The call said: ${it.said}. ` + it.fixture.log().slice(-2000), 40000);
const within = (promise, ms, why) => Promise.race([promise, new Promise((_, fail) => setTimeout(() => fail(new Error(why)), ms).unref())]);

/** The call is over at once and says so; the agent has the message, in the turn that asked. */
async function reached(it, card, message) {
  const told = await within(it.asked, 15000, "The call went on waiting for the card, so the agent never read the message.");
  assert.match(told.text, card.told);
  await until(() => it.had(WORDS) === 1, () => "The agent never had the message: " + it.fixture.log().slice(-2000));
  it.fixture.go("go");
  const rows = await it.fixture.idles(id);
  assert.match(texts(rows), /Acting on it\./);
  assert.equal(rows.filter(row => row.type === "idle").length, 1);
  assert.equal(rows.filter(row => row.type === "user" && row.id === message).length, 1, JSON.stringify(rows.map(row => [row.type, row.id])));
  assert.equal(it.had(WORDS), 1, "It was told twice");
  if (it.prompts) assert.equal(it.prompts(), 1);
  const queue = await call(it.fixture, "GET", "queue?items=1");
  assert.deepEqual(queue.json.items ?? [], [], queue.text);
  assert.equal((await asksOf(it.fixture, card.kind)).length, card.stays ? 1 : 0);
}

for (const [what, card] of Object.entries(cards)) {
  const skip = card.kind === "permission" && !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build.";
  for (const agent of Object.keys(agents)) {
    test(`${agent}: a message sent while ${what} waits reaches it in the same turn`, { timeout: 120000, skip }, async t => {
      const it = await atItsCard(t, agent, card);
      const ask = await shown(it, card);
      await send(it.fixture, "msg_meanwhile01", WORDS);
      await reached(it, card, "msg_meanwhile01");
      if (card.stays) {
        // Their words were no answer to it: that's still theirs to give, on the same card.
        assert.equal((await asksOf(it.fixture, card.kind))[0].id, ask.id);
        assert.equal((await asksOf(it.fixture, card.kind))[0].posted, true);
      }
    });
  }
}

const vault = cards["a Vault request"];
for (const agent of ["Claude Code", "Grok Build", "Antigravity"]) {
  test(`${agent}: a message sent just before the card, still unread, isn't kept waiting by it`, { timeout: 120000 }, async t => {
    const it = await atItsCard(t, agent, vault, async it => {
      await send(it.fixture, "msg_before00001", WORDS);
      if (agent !== "Antigravity") await until(() => it.had(WORDS) === 1, `${agent} never had the message`);
    });
    await reached(it, vault, "msg_before00001");
  });
}

test("a message for after the turn, and another agent's, leave the card waiting", { timeout: 120000 }, async t => {
  const it = await atItsCard(t, "Codex", vault);
  const ask = await shown(it, vault);
  seed(it.fixture, "ses_other");
  await send(it.fixture, "msg_after000001", "And then the invoices", "queue");
  const letter = await request(it.fixture.listener, "POST", "kuvo/agent-tools", { name: "send_message", session: "ses_other", arguments: { to: id, text: "The build is green" } }, headers);
  assert.equal(letter.json?.isError, false, letter.text);
  await until(() => it.had("The build is green") === 1, "The letter never reached Codex");
  let over = false;
  it.asked.then(() => { over = true; });
  // A late callback from the letter must leave the original call open.
  await new Promise(done => setTimeout(done, 1500));
  assert.equal(over, false, "The call ended though the person said nothing to it");
  assert.equal((await asksOf(it.fixture, "vault"))[0].posted ?? false, false);
  const reply = await call(it.fixture, "POST", `asks/${ask.id}`, { answer: "reject" });
  assert.equal(reply.status, 200, reply.text);
  await within(it.asked, 15000, "The answer never reached the call");
  it.fixture.go("go");
  await it.fixture.idles(id);
});

test("Claude Code: Kuvo starting again while the card waits still lets a message through", { timeout: 150000 }, async t => {
  const it = await atItsCard(t, "Claude Code", vault);
  const ask = await shown(it, vault);
  await it.fixture.crash();
  await it.fixture.start();
  assert.equal((await shown(it, vault)).id, ask.id);
  await send(it.fixture, "msg_restart0001", WORDS);
  // (Its call went with the Kuvo that had it, and says so: it isn't made twice.)
  await reached(it, { ...vault, told: /claimed this operation/ }, "msg_restart0001");
});

/** A page at `from` that goes on to `to` once `go()` said so. */
async function moving(t, from, to, words = "") {
  let moves = false, moved = false;
  const url = await page(t, req => {
    if (req.url === "/moves") return String(moves);
    // A request for /inside can arrive while Chrome still shows the previous origin.
    if (req.url === "/inside") return `<title>Inside</title><script>addEventListener("load", () => fetch("/loaded"))</script>`;
    if (req.url === "/loaded") { moved = req.headers.host.split(":")[0] === to; return "ok"; }
    return `<title>Check</title>${words}<script>setInterval(async () => { if (await (await fetch("/moves")).text() === "true") location = "http://${to}:" + location.port + "/inside"; }, 100)</script>`;
  });
  return { url: url.replace("127.0.0.1", from), go: async () => {
    moves = true;
    await until(() => moved, "The page never went on");
  } };
}
const noChrome = !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build.";

test("a page that went on to a site you're asked about meanwhile doesn't keep the message waiting", { timeout: 120000, skip: noChrome }, async t => {
  const { url, go } = await moving(t, "127.0.0.1", "localhost");
  const card = { ...cards["a browser card"], url, settings: { permissions: [{ action: "webfetch", resource: "localhost", effect: "ask" }] } };
  const it = await atItsCard(t, "Codex", card);
  await shown(it, card);
  await go();
  await send(it.fixture, "msg_meanwhile01", WORDS);
  await reached(it, card, "msg_meanwhile01");
});

test("nor does one that went on while a Vault request waited to sign in on it", { timeout: 120000, skip: noChrome }, async t => {
  const { url, go } = await moving(t, "localhost", "127.0.0.1", "<input type=password aria-label=Password>");
  const card = {
    ...vault, name: "browser_sign_in", args: { password: 0, item: "Check login" }, url, browser: true,
    item: { kind: "login", name: "Check login", sites: [url], values: { password: "made-up-value" } }, grant: { who: { everyone: true }, how: "ask" },
    settings: { permissions: [{ action: "webfetch", resource: "127.0.0.1", effect: "ask" }] },
  };
  const it = await atItsCard(t, "Codex", card);
  await shown(it, card);
  await go();
  await send(it.fixture, "msg_meanwhile01", WORDS);
  await reached(it, card, "msg_meanwhile01");
  assert.deepEqual(await asksOf(it.fixture, "permission"), []);
});

test("a late answer to a Vault request leaves an open browser card alone", { timeout: 120000, skip: noChrome }, async t => {
  const later = [{ name: "browser_navigate", arguments: { url: await page(t) } }, { name: "browser_ask_user", arguments: { instruction: "Get past the check" } }];
  const it = await atItsCard(t, "Codex", { ...vault, browser: true, later });
  const ask = await shown(it, vault);
  await send(it.fixture, "msg_meanwhile01", WORDS);
  await within(it.asked, 15000, "The request kept the message waiting");
  // Codex has read it, and goes on to a page.
  it.fixture.go("go");
  await until(async () => toolCalls(await it.fixture.rows(id)).some(call => call.name === "kuvo_browser_ask_user" && call.state?.status === "running"), "Its next step never ran", 30000);
  const opened = await it.tools.call("call_tool", later[0]);
  assert.equal(opened.isError, false, opened.text);
  let over = false;
  const step = it.tools.call("call_tool", later[1]);
  step.then(() => { over = true; }, () => { over = true; });
  const card = await until(async () => (await asksOf(it.fixture, "permission"))[0], "No card for the page", 30000);
  const reply = await call(it.fixture, "POST", `asks/${ask.id}`, { answer: "reject" });
  assert.equal(reply.status, 200, reply.text);
  await until(() => it.had("[The user answered]") === 1, "The answer never reached Codex", 20000);
  // Catch a late dismissal of the unrelated browser card after the Vault answer arrives.
  await new Promise(done => setTimeout(done, 1500));
  assert.equal(over, false, "The answer to the Vault took the browser's card away");
  assert.deepEqual((await asksOf(it.fixture, "permission")).map(each => each.id), [card.id]);
  // What they write still does.
  await send(it.fixture, "msg_after000001", "Leave it");
  await within(step, 15000, "Their message never ended the card's wait");
  it.fixture.go("later");
  await it.fixture.idles(id);
});

// Apps open what an agent shows in the side panel from its step as it's kept. A page is in it by its
// address, with no path beside it: an app from before pages could be shown looks only for the path,
// and opens nothing.
for (const agent of Object.keys(agents)) {
  test(`${agent}: a page it shows in the panel reaches the apps by its address, with no path`, { timeout: 120000 }, async t => {
    const given = { name: "show_in_panel", arguments: { url: "https://bank.example/check" } };
    const it = await agents[agent](t, [given]);
    await it.fixture.start();
    await it.fixture.prompt(id, "Get the prices");
    if (it.ask) await it.ask();
    it.fixture.go("go");
    const [step, ...more] = toolCalls(await it.fixture.idles(id));
    assert.equal(more.length, 0);
    assert.equal(step.name, "kuvo_show_in_panel");
    assert.equal(step.state.status, "completed");
    assert.deepEqual(step.state.input, given.arguments);
    t.diagnostic("wire " + JSON.stringify(step));
  });
}
